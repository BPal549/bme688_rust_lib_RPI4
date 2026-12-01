use axum::{
    extract::State,
    response::Html,
    routing::get,
    Router,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::sensor_lib;

/// Everything the handlers may access. Clone is cheap: it only copies the Arcs.
#[derive(Clone)]
struct AppState {
    history : Arc<Mutex<VecDeque<sensor_lib::Reading>>>,
}

#[tokio::main]
pub async fn build_app() {
    // shared state: the sensor thread writes the history, the handlers read it
    let state = AppState { history : Arc::new(Mutex::new(VecDeque::new())) };

    //start sensor and stuff; the sensor moves into the thread
    let sensor = sensor_lib::Bme688::new();
    sensor.start_meas_thread(1000, state.history.clone());   // clone copies the Arc, not the data

    // build our application with a single route
    let app = Router::new()
        .route("/test", get(hello))
        .route("/raw" , get(raw))
        .route("/"    , get(main_app))
        .route("/charts", get(charts))                        // SVG charts, polled by the page
        .with_state(state);                                   // hand the state to axum

    // run it with hyper on localhost:3000
    axum::Server::bind(&"0.0.0.0:3000".parse().unwrap())
        .serve(app.into_make_service())
        .await
        .unwrap();
}

async fn hello() -> &'static str {
    "Hello, World! This is a test site that shows the server is running, very nice."
}


async fn raw(State(state) : State<AppState>) -> String {
    let history = state.history.lock().unwrap();
    match history.back() {                                    // newest reading
        Some(r) => format!("Current readings: Temperature: {:.2} °C, Humidity: {:.2} %RH, Pressure: {:.2} hPa; at time: {:.2}", r.temperature, r.humidity, r.pressure, r.timediff),
        None    => "No readings yet".to_string(),
    }
}


/// Main page. Static HTML; the charts are loaded into the <div> by htmx:
///   hx-get="/charts"              -> request this URL ...
///   hx-trigger="load, every 1s"   -> ... once when the page loads, then every second
/// and the response (the SVGs) replaces the content of the <div>. No hand-written JS.
async fn main_app() -> Html<&'static str> {
    Html(r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <title>BME688 Live</title>
  <script src="https://unpkg.com/htmx.org@1.9.12"></script>
  <style>
    body { font-family: sans-serif; max-width: 800px; margin: 2em auto; padding: 0 1em; }
    svg  { width: 100%; height: auto; background: #fafafa; border: 1px solid #ddd; margin-bottom: 1em; }
  </style>
</head>
<body>
  <h1>BME688 Live Readings</h1>
  <div hx-get="/charts" hx-trigger="load, every 1s">Loading...</div>
</body>
</html>"#)
}

/// Returns the three charts as one HTML fragment (three <svg> elements).
async fn charts(State(state) : State<AppState>) -> Html<String> {
    // Copy the data out and release the lock right away; building the SVG
    // strings happens without holding it, so the sensor thread is never blocked.
    let (temp, hum, press) = {
        let history = state.history.lock().unwrap();
        let temp  : Vec<(f64, f64)> = history.iter().map(|r| (r.timediff, r.temperature)).collect();
        let hum   : Vec<(f64, f64)> = history.iter().map(|r| (r.timediff, r.humidity)).collect();
        let press : Vec<(f64, f64)> = history.iter().map(|r| (r.timediff, r.pressure)).collect();
        (temp, hum, press)
    };                                                        // lock released here

    Html(format!("{}{}{}",
        svg_chart("Temperature", "°C",  &temp,  "#d62728"),
        svg_chart("Humidity",    "%RH", &hum,   "#1f77b4"),
        svg_chart("Pressure",    "hPa", &press, "#2ca02c"),
    ))
}

/// Draws one line chart as SVG text.
/// `points` = (time in s, value), oldest first. The y-axis scales to the data.
fn svg_chart(title : &str, unit : &str, points : &[(f64, f64)], color : &str) -> String {
    // canvas size and margins (in SVG units; the browser scales the whole thing)
    const W      : f64 = 600.0;
    const H      : f64 = 200.0;
    const LEFT   : f64 = 60.0;    // room for the y labels
    const RIGHT  : f64 = 10.0;
    const TOP    : f64 = 25.0;    // room for the title
    const BOTTOM : f64 = 25.0;    // room for the x labels

    // a line needs at least two points
    if points.len() < 2 {
        return format!(r#"<svg viewBox="0 0 {W} {H}" xmlns="http://www.w3.org/2000/svg"><text x="{LEFT}" y="100">{title}: waiting for data...</text></svg>"#);
    }

    // x range: first to last timestamp (guard against a zero-width range)
    let t_min = points[0].0;
    let mut t_max = points[points.len() - 1].0;
    if t_max <= t_min {
        t_max = t_min + 1.0;
    }

    // y range: min/max of the values plus 10 % padding, so the line doesn't touch the border
    let mut v_min = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let mut v_max = points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let pad = ((v_max - v_min) * 0.1).max(0.05);              // at least 0.05, for a flat line
    v_min -= pad;
    v_max += pad;

    // value -> pixel. SVG y grows downwards, so the largest value maps to TOP.
    let x = |t : f64| LEFT + (t - t_min) / (t_max - t_min) * (W - LEFT - RIGHT);
    let y = |v : f64| TOP + (v_max - v) / (v_max - v_min) * (H - TOP - BOTTOM);

    // "x1,y1 x2,y2 ..." for the <polyline>
    let polyline : String = points.iter()
        .map(|&(t, v)| format!("{:.1},{:.1} ", x(t), y(v)))
        .collect();

    let current  = points[points.len() - 1].1;
    let x_right  = W - RIGHT;          // right end of the x-axis
    let y_bottom = H - BOTTOM;         // position of the x-axis
    let label_x  = LEFT - 5.0;         // y labels sit just left of the axis
    let label_t  = TOP + 4.0;          // baseline of the top y label
    let label_b  = H - 6.0;            // baseline of the x labels

    format!(r##"<svg viewBox="0 0 {W} {H}" xmlns="http://www.w3.org/2000/svg">
  <text x="{LEFT}" y="16" font-size="14" font-weight="bold">{title}: {current:.2} {unit}</text>
  <line x1="{LEFT}" y1="{TOP}" x2="{LEFT}" y2="{y_bottom}" stroke="#888"/>
  <line x1="{LEFT}" y1="{y_bottom}" x2="{x_right}" y2="{y_bottom}" stroke="#888"/>
  <text x="{label_x}" y="{label_t}" font-size="11" text-anchor="end">{v_max:.2}</text>
  <text x="{label_x}" y="{y_bottom}" font-size="11" text-anchor="end">{v_min:.2}</text>
  <text x="{LEFT}" y="{label_b}" font-size="11">{t_min:.0} s</text>
  <text x="{x_right}" y="{label_b}" font-size="11" text-anchor="end">{t_max:.0} s</text>
  <polyline points="{polyline}" fill="none" stroke="{color}" stroke-width="1.5"/>
</svg>"##)
}
