//! The forecast, from open-meteo.com, which needs no account or key. Nothing is
//! sent until a city has been typed, and then only that name and, to get the
//! forecast, where it is. Fetching waits on the network, so it belongs on a
//! background thread.

use std::ffi::c_void;

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Data::Json::{JsonArray, JsonObject};
use windows::Win32::Globalization::GetLocaleInfoEx;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

use crate::config::Units;

const GEOCODING: &str = "geocoding-api.open-meteo.com";
const FORECAST: &str = "api.open-meteo.com";
/// Far more than either answer needs.
const LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub name: &'static str,
    pub code: u32,
    pub high: f64,
    pub low: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// The place found for the city typed.
    pub place: String,
    pub temperature: f64,
    pub feels: f64,
    pub code: u32,
    pub day: bool,
    pub days: Vec<Day>,
}

struct Place {
    name: String,
    latitude: f64,
    longitude: f64,
}

/// Whether the locale measures the American way, and so in Fahrenheit.
pub fn fahrenheit(units: Units) -> bool {
    /// `LOCALE_IMEASURE`: 1 for US measure.
    const MEASURE: u32 = 0x0d;
    match units {
        Units::Celsius => false,
        Units::Fahrenheit => true,
        Units::Auto => {
            let mut value = [0u16; 4];
            unsafe { GetLocaleInfoEx(PCWSTR::null(), MEASURE, Some(&mut value)) };
            value[0] == u16::from(b'1')
        }
    }
}

/// Text made safe to put in an address.
fn escape(words: &str) -> String {
    words
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The day of the week of a date written `2026-12-28`.
fn weekday(date: &str) -> &'static str {
    let mut parts = date.split('-').map(|part| part.parse::<i64>().ok());
    let (Some(Some(year)), Some(Some(month)), Some(Some(day))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return "";
    };
    // Sakamoto's method.
    let shift = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let Some(&offset) = usize::try_from(month - 1).ok().and_then(|at| shift.get(at)) else {
        return "";
    };
    let year = if month < 3 { year - 1 } else { year };
    let at = (year + year / 4 - year / 100 + year / 400 + offset + day).rem_euclid(7);
    ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][at as usize]
}

/// Words for the World Meteorological Organization's weather codes.
pub fn describe(code: u32) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Cloudy",
        45 | 48 => "Fog",
        51..=57 => "Drizzle",
        61..=67 => "Rain",
        71..=77 | 85 | 86 => "Snow",
        80..=82 => "Showers",
        95..=99 => "Thunderstorms",
        _ => "",
    }
}

/// An emoji for a weather code.
pub fn symbol(code: u32, day: bool) -> &'static str {
    match code {
        0 | 1 if day => "\u{2600}\u{FE0F}",
        0 | 1 => "\u{1F319}",
        2 if day => "\u{26C5}",
        2 | 3 => "\u{2601}\u{FE0F}",
        45 | 48 => "\u{1F32B}\u{FE0F}",
        51..=67 | 80..=82 => "\u{1F327}\u{FE0F}",
        71..=77 | 85 | 86 => "\u{2744}\u{FE0F}",
        95..=99 => "\u{26C8}\u{FE0F}",
        _ => "",
    }
}

/// The place in the geocoding answer that best fits what follows the city's
/// comma, such as the state in `Portland, Maine`.
fn choose(answer: &str, hint: &str) -> Result<Option<Place>> {
    let answer = JsonObject::Parse(&HSTRING::from(answer))?;
    let Ok(results) = answer.GetNamedArray(&HSTRING::from("results")) else {
        return Ok(None);
    };
    let text = |place: &JsonObject, name: &str| {
        place.GetNamedString(&HSTRING::from(name)).map(|s| s.to_string()).unwrap_or_default()
    };
    let hint = hint.trim().to_lowercase();
    let mut chosen = None;
    for at in 0..results.Size()? {
        let place = results.GetObjectAt(at)?;
        let fits = !hint.is_empty()
            && ["admin1", "country", "country_code"]
                .iter()
                .any(|key| text(&place, key).to_lowercase().starts_with(&hint));
        if fits {
            chosen = Some(place);
            break;
        }
        chosen.get_or_insert(place);
    }
    let Some(place) = chosen else { return Ok(None) };
    let mut name = text(&place, "name");
    let region = Some(text(&place, "admin1")).filter(|r| !r.is_empty() && *r != name);
    if let Some(region) = region.or_else(|| Some(text(&place, "country"))) {
        if !region.is_empty() {
            name = format!("{name}, {region}");
        }
    }
    Ok(Some(Place {
        name,
        latitude: place.GetNamedNumber(&HSTRING::from("latitude"))?,
        longitude: place.GetNamedNumber(&HSTRING::from("longitude"))?,
    }))
}

fn read_forecast(answer: &str, place: String) -> Result<Report> {
    let answer = JsonObject::Parse(&HSTRING::from(answer))?;
    let current = answer.GetNamedObject(&HSTRING::from("current"))?;
    let number = |name: &str| current.GetNamedNumber(&HSTRING::from(name));
    let daily = answer.GetNamedObject(&HSTRING::from("daily"))?;
    let list = |name: &str| -> Result<JsonArray> { daily.GetNamedArray(&HSTRING::from(name)) };
    let (dates, codes) = (list("time")?, list("weather_code")?);
    let (highs, lows) = (list("temperature_2m_max")?, list("temperature_2m_min")?);
    let mut days = Vec::new();
    for at in 0..dates.Size()? {
        days.push(Day {
            name: weekday(&dates.GetStringAt(at)?.to_string()),
            code: codes.GetNumberAt(at)? as u32,
            high: highs.GetNumberAt(at)?,
            low: lows.GetNumberAt(at)?,
        });
    }
    Ok(Report {
        place,
        temperature: number("temperature_2m")?,
        feels: number("apparent_temperature")?,
        code: number("weather_code")? as u32,
        day: number("is_day")? != 0.0,
        days,
    })
}

/// Closes a WinHTTP handle when it goes.
struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() {
            Err(windows::core::Error::from_thread())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// Fetches `path` from `host` over HTTPS.
fn get(host: &str, path: &str) -> Result<String> {
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Vitrine"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 10_000)?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let (mut status, mut length) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut length,
            std::ptr::null_mut(),
        )?;
        if status != 200 {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                format!("{host} answered {status}"),
            ));
        }

        let mut body = Vec::new();
        loop {
            let mut waiting = 0;
            WinHttpQueryDataAvailable(request.0, &mut waiting)?;
            if waiting == 0 || body.len() > LIMIT {
                break;
            }
            let at = body.len();
            body.resize(at + waiting as usize, 0);
            let mut read = 0;
            WinHttpReadData(
                request.0,
                body[at..].as_mut_ptr() as *mut c_void,
                waiting,
                &mut read,
            )?;
            body.truncate(at + read as usize);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

/// The weather for a city as typed, or why there is none.
pub fn fetch(city: &str, fahrenheit: bool) -> std::result::Result<Report, String> {
    let failed = |error: windows::core::Error| {
        crate::app::log(&format!("weather: {error}"));
        "Could not get the weather. Check the connection.".to_string()
    };
    let (name, hint) = city.split_once(',').unwrap_or((city, ""));
    let search = format!("/v1/search?count=10&language=en&format=json&name={}", escape(name.trim()));
    let place = choose(&get(GEOCODING, &search).map_err(failed)?, hint)
        .map_err(failed)?
        .ok_or_else(|| format!("No place called {name} was found."))?;

    let unit = if fahrenheit { "fahrenheit" } else { "celsius" };
    let path = format!(
        "/v1/forecast?latitude={:.2}&longitude={:.2}&timezone=auto&forecast_days=5\
         &temperature_unit={unit}\
         &current=temperature_2m,apparent_temperature,weather_code,is_day\
         &daily=weather_code,temperature_2m_max,temperature_2m_min",
        place.latitude, place.longitude
    );
    read_forecast(&get(FORECAST, &path).map_err(failed)?, place.name).map_err(failed)
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    use super::*;

    fn com() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    }

    #[test]
    fn a_city_is_made_safe_for_an_address() {
        assert_eq!(escape("St. Louis"), "St.%20Louis");
        assert_eq!(escape("Zürich&x=1"), "Z%C3%BCrich%26x%3D1");
    }

    #[test]
    fn a_chosen_unit_needs_no_locale() {
        assert!(fahrenheit(Units::Fahrenheit));
        assert!(!fahrenheit(Units::Celsius));
    }

    #[test]
    fn codes_have_words_and_a_picture() {
        for code in [0, 1, 2, 3, 45, 51, 61, 71, 80, 85, 95] {
            assert!(!describe(code).is_empty(), "{code}");
            assert!(!symbol(code, true).is_empty() && !symbol(code, false).is_empty(), "{code}");
        }
        assert_ne!(symbol(0, true), symbol(0, false));
        assert_eq!((describe(42), symbol(42, true)), ("", ""));
    }

    #[test]
    fn dates_name_their_day() {
        assert_eq!(weekday("2026-12-28"), "Mon");
        assert_eq!(weekday("2024-02-29"), "Thu");
        assert_eq!(weekday("2026-01-01"), "Thu");
        assert_eq!(weekday("soon"), "");
        assert_eq!(weekday("2026-13-01"), "");
    }

    #[test]
    fn what_follows_the_comma_picks_the_place() {
        com();
        let answer = r#"{"results":[
            {"name":"Portland","latitude":45.5,"longitude":-122.6,"admin1":"Oregon",
             "country":"United States","country_code":"US"},
            {"name":"Portland","latitude":43.6,"longitude":-70.2,"admin1":"Maine",
             "country":"United States","country_code":"US"}]}"#;
        assert_eq!(choose(answer, "").unwrap().unwrap().name, "Portland, Oregon");
        assert_eq!(choose(answer, " maine").unwrap().unwrap().name, "Portland, Maine");
        assert_eq!(choose(answer, "France").unwrap().unwrap().name, "Portland, Oregon");
        assert!(choose("{}", "").unwrap().is_none());
    }

    #[test]
    fn a_forecast_is_read() {
        com();
        let answer = r#"{"current":{"temperature_2m":41.3,"apparent_temperature":35.0,
            "weather_code":3,"is_day":1},"daily":{"time":["2026-12-28","2026-12-29"],
            "weather_code":[3,61],"temperature_2m_max":[45,50.5],"temperature_2m_min":[30,33]}}"#;
        let report = read_forecast(answer, "Here".into()).unwrap();
        assert_eq!((report.temperature, report.code, report.day), (41.3, 3, true));
        assert_eq!(report.days[1], Day { name: "Tue", code: 61, high: 50.5, low: 33.0 });
        assert!(read_forecast("{}", String::new()).is_err());
    }

    #[test]
    #[ignore = "asks open-meteo.com about London"]
    fn fetch_a_real_forecast() {
        com();
        println!("{:#?}", fetch("London, England", false));
    }
}
