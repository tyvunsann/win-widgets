//! Edit these values to customize the widgets, then rebuild.

pub struct Config {
    /// Name shown on the weather card.
    pub city: &'static str,
    /// Find your coordinates by right-clicking a spot in Google Maps.
    pub latitude: f64,
    pub longitude: f64,
    /// true = °F and mph, false = °C and km/h.
    pub fahrenheit: bool,
    /// How often to refresh the weather (minutes).
    pub weather_refresh_mins: u64,
    /// false = sit on the desktop behind other windows (Mac-style).
    /// true  = float above everything. Can also be toggled from the right-click menu.
    pub start_on_top: bool,
    /// Where the widgets first appear on screen (pixels from the top-left).
    /// Drag them anywhere after launching.
    pub position: [f32; 2],
    /// Default widget size. 1.0 = original, 1.5 = 50% bigger, etc.
    /// You can also resize with Ctrl + scroll or the right-click menu; that
    /// choice is remembered and overrides this ("Reset" returns to this value).
    pub scale: f32,
}

pub const CONFIG: Config = Config {
    city: "Lowell",
    latitude: 42.6334,
    longitude: -71.3162,
    fahrenheit: true,
    weather_refresh_mins: 15,
    start_on_top: false,
    position: [40.0, 40.0],
    scale: 1.4,
};
