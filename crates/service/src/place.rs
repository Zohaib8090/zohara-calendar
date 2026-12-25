//! Which country the person is in, for its holidays.
//!
//! The location service is asked for the rough place only. The country is
//! looked up in a file here, so the place itself goes nowhere and is not kept.
//! Without the location service, the time zone says which country it is.

use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use zbus::{Connection, proxy, zvariant::OwnedObjectPath};

const BORDERS: &str = include_str!("../../../data/borders.txt");
/// The desktop asks the person the first time, so give them a while.
const PATIENCE: Duration = Duration::from_secs(120);

struct Country {
    code: &'static str,
    name: &'static str,
    rings: Vec<Vec<(f64, f64)>>,
}

fn countries() -> &'static [Country] {
    static COUNTRIES: OnceLock<Vec<Country>> = OnceLock::new();
    COUNTRIES.get_or_init(|| read(BORDERS))
}

fn read(text: &'static str) -> Vec<Country> {
    let mut countries: Vec<Country> = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        if let Some((code, name)) = line.strip_prefix('@').and_then(|line| line.split_once('|')) {
            countries.push(Country { code, name, rings: Vec::new() });
            continue;
        }
        let (mut x, mut y) = (0.0, 0.0);
        let points = line.split(',').filter_map(|step| {
            let (dx, dy) = step.split_once(' ')?;
            x += dx.parse::<f64>().ok()? / 100.0;
            y += dy.parse::<f64>().ok()? / 100.0;
            Some((x, y))
        });
        let ring = points.collect();
        if let Some(country) = countries.last_mut() {
            country.rings.push(ring);
        }
    }
    countries
}

pub fn name(code: &str) -> Option<&'static str> {
    countries().iter().find(|country| country.code == code).map(|country| country.name)
}

/// Code and name of every country, by name.
pub fn all() -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<_> = countries().iter().map(|country| (country.code, country.name)).collect();
    all.sort_by_key(|(_, name)| name.to_lowercase());
    all.dedup_by_key(|(code, _)| *code);
    all
}

/// The country at a point, or the one with the nearest coast within half a
/// degree, because the outlines are a little simpler than the land.
pub fn at(latitude: f64, longitude: f64) -> Option<&'static str> {
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        return None;
    }
    // Counts how many edges a line to the east crosses; holes work by themselves.
    let inside = |country: &&Country| {
        let crossed = |ring: &Vec<(f64, f64)>| {
            let edges = ring.windows(2).filter(|edge| {
                let ((x1, y1), (x2, y2)) = (edge[0], edge[1]);
                (y1 > latitude) != (y2 > latitude) && longitude < (x2 - x1) * (latitude - y1) / (y2 - y1) + x1
            });
            edges.count()
        };
        country.rings.iter().map(crossed).sum::<usize>() % 2 == 1
    };
    if let Some(country) = countries().iter().find(inside) {
        return Some(country.code);
    }
    let narrow = latitude.to_radians().cos();
    let away = |country: &Country| {
        let points = country.rings.iter().flatten();
        points.map(|(x, y)| ((x - longitude) * narrow).hypot(y - latitude)).fold(f64::MAX, f64::min)
    };
    let nearest = countries().iter().map(|country| (away(country), country.code)).min_by(|a, b| a.0.total_cmp(&b.0));
    nearest.filter(|(away, _)| *away < 0.5).map(|(_, code)| code)
}

/// The country that a time zone belongs to, from the system's own list.
pub fn of_zone(zone: &str) -> Option<String> {
    static ZONES: OnceLock<String> = OnceLock::new();
    let table = ZONES.get_or_init(|| std::fs::read_to_string("/usr/share/zoneinfo/zone.tab").unwrap_or_default());
    // A few names that systems still use for a zone that was renamed.
    let zone = match zone {
        "Asia/Calcutta" => "Asia/Kolkata",
        "Asia/Katmandu" => "Asia/Kathmandu",
        "Asia/Dacca" => "Asia/Dhaka",
        "Asia/Saigon" => "Asia/Ho_Chi_Minh",
        "Asia/Rangoon" => "Asia/Yangon",
        "Europe/Kiev" => "Europe/Kyiv",
        "America/Buenos_Aires" => "America/Argentina/Buenos_Aires",
        zone => zone,
    };
    table.lines().filter(|line| !line.starts_with('#')).find_map(|line| {
        let mut parts = line.split('\t');
        let code = parts.next()?;
        (parts.nth(1)? == zone).then(|| code.to_owned())
    })
}

#[proxy(
    interface = "org.freedesktop.GeoClue2.Manager",
    default_service = "org.freedesktop.GeoClue2",
    default_path = "/org/freedesktop/GeoClue2/Manager",
    gen_blocking = false
)]
trait Location {
    fn get_client(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.GeoClue2.Client",
    default_service = "org.freedesktop.GeoClue2",
    gen_blocking = false
)]
trait Client {
    fn start(&self) -> zbus::Result<()>;
    fn stop(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_desktop_id(&self, id: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_requested_accuracy_level(&self, level: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn location_updated(&self, old: OwnedObjectPath, new: OwnedObjectPath) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.GeoClue2.Location",
    default_service = "org.freedesktop.GeoClue2",
    gen_blocking = false
)]
trait Position {
    #[zbus(property)]
    fn latitude(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn longitude(&self) -> zbus::Result<f64>;
}

/// Asks the location service once. `Ok(None)` is a place in no country.
pub async fn locate() -> zbus::Result<Option<&'static str>> {
    /// A city is the roughest place that is sure to be in the right country.
    const CITY: u32 = 4;
    let bus = Connection::system().await?;
    let client = LocationProxy::new(&bus).await?.get_client().await?;
    let client = ClientProxy::builder(&bus).path(client)?.build().await?;
    client.set_desktop_id("os.zohara.Calendar").await?;
    client.set_requested_accuracy_level(CITY).await?;
    let mut updates = client.receive_location_updated().await?;
    let found = tokio::time::timeout(PATIENCE, async {
        client.start().await?;
        let update = updates.next().await.ok_or(zbus::Error::InvalidReply)?;
        let position = PositionProxy::builder(&bus).path(update.args()?.new)?.build().await?;
        Ok(at(position.latitude().await?, position.longitude().await?))
    });
    let found = found.await.unwrap_or_else(|_| Err(zbus::Error::Failure("no answer about the location".into())));
    let _ = client.stop().await;
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cities_are_in_their_countries() {
        for (city, latitude, longitude, code) in [
            ("Karachi", 24.86, 67.01, "PK"),
            ("Lahore, by the border", 31.55, 74.34, "PK"),
            ("Islamabad", 33.68, 73.05, "PK"),
            ("Peshawar", 34.01, 71.58, "PK"),
            ("Gwadar, on the coast", 25.12, 62.33, "PK"),
            ("Amritsar", 31.63, 74.87, "IN"),
            ("Kabul", 34.53, 69.17, "AF"),
            ("Dubai", 25.20, 55.27, "AE"),
            ("London", 51.51, -0.13, "GB"),
            ("New York", 40.71, -74.01, "US"),
            ("Sydney", -33.87, 151.21, "AU"),
            ("Singapore", 1.35, 103.82, "SG"),
            ("Paris", 48.86, 2.35, "FR"),
            ("Oslo", 59.91, 10.75, "NO"),
            ("Maseru, inside another country", -29.31, 27.48, "LS"),
            ("Johannesburg", -26.20, 28.05, "ZA"),
            ("Suva", -18.14, 178.44, "FJ"),
        ] {
            assert_eq!(at(latitude, longitude), Some(code), "{city}");
        }
        assert_eq!(at(0.0, -30.0), None, "the middle of the Atlantic");
        assert_eq!((at(f64::NAN, 0.0), at(91.0, 0.0)), (None, None));
        assert_eq!(name("PK"), Some("Pakistan"));
        assert!(all().len() > 200);
    }

    #[test]
    fn zones_are_in_their_countries() {
        for (zone, code) in
            [("Asia/Karachi", "PK"), ("Asia/Calcutta", "IN"), ("Europe/London", "GB"), ("America/New_York", "US")]
        {
            assert_eq!(of_zone(zone).as_deref(), Some(code), "{zone}");
        }
        assert_eq!((of_zone("UTC"), of_zone("")), (None, None));
    }
}
