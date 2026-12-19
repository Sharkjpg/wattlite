//! One-time electricity price lookup from the machine's public IP.
//!
//! Location: ip-api.com (free, no key, plain http, gives country and US state).
//! Price:    average US residential price by state, built in from EIA Electric
//!           Power Monthly Table 5.6.A, September 2026 (preliminary). Built in, so
//!           the lookup is one small request and needs no API key.

use crate::http;
use std::time::Duration;

pub const SOURCE: &str = "EIA Electric Power Monthly Table 5.6.A, Sep 2026";
/// Short form shown in the UI.
pub const SOURCE_SHORT: &str = "EIA Sep 2026";

/// (state code, name, residential cents per kWh)
pub const US_STATES: &[(&str, &str, f64)] = &[
    ("AL", "Alabama", 16.64),
    ("AK", "Alaska", 28.00),
    ("AZ", "Arizona", 14.92),
    ("AR", "Arkansas", 14.54),
    ("CA", "California", 30.86),
    ("CO", "Colorado", 17.88),
    ("CT", "Connecticut", 27.09),
    ("DE", "Delaware", 18.89),
    ("DC", "District of Columbia", 25.82),
    ("FL", "Florida", 14.74),
    ("GA", "Georgia", 16.27),
    ("HI", "Hawaii", 48.31),
    ("ID", "Idaho", 14.39),
    ("IL", "Illinois", 19.14),
    ("IN", "Indiana", 17.05),
    ("IA", "Iowa", 14.99),
    ("KS", "Kansas", 15.83),
    ("KY", "Kentucky", 13.54),
    ("LA", "Louisiana", 13.33),
    ("ME", "Maine", 31.29),
    ("MD", "Maryland", 21.54),
    ("MA", "Massachusetts", 30.97),
    ("MI", "Michigan", 23.17),
    ("MN", "Minnesota", 17.37),
    ("MS", "Mississippi", 14.47),
    ("MO", "Missouri", 16.01),
    ("MT", "Montana", 15.69),
    ("NE", "Nebraska", 13.87),
    ("NV", "Nevada", 13.25),
    ("NH", "New Hampshire", 29.17),
    ("NJ", "New Jersey", 24.64),
    ("NM", "New Mexico", 16.96),
    ("NY", "New York", 28.42),
    ("NC", "North Carolina", 15.41),
    ("ND", "North Dakota", 14.29),
    ("OH", "Ohio", 19.09),
    ("OK", "Oklahoma", 15.22),
    ("OR", "Oregon", 15.73),
    ("PA", "Pennsylvania", 22.20),
    ("RI", "Rhode Island", 29.93),
    ("SC", "South Carolina", 16.50),
    ("SD", "South Dakota", 16.31),
    ("TN", "Tennessee", 13.29),
    ("TX", "Texas", 15.91),
    ("UT", "Utah", 13.41),
    ("VT", "Vermont", 24.83),
    ("VA", "Virginia", 17.74),
    ("WA", "Washington", 15.00),
    ("WV", "West Virginia", 16.23),
    ("WI", "Wisconsin", 19.42),
    ("WY", "Wyoming", 14.96),
];
pub const US_AVERAGE: f64 = 18.17;

#[derive(Debug, Clone, PartialEq)]
pub struct Detected {
    pub rate: f64,
    pub currency: String,
    pub place: String,
    pub note: String,
}

pub fn rate_for(country: &str, region: &str, region_name: &str) -> Result<Detected, String> {
    if country != "US" {
        return Err(format!(
            "located in {country}, but built-in prices cover US states only; set it with `wattlite rate set <price per kWh>`"
        ));
    }
    let hit = US_STATES.iter().find(|(c, n, _)| c.eq_ignore_ascii_case(region) || n.eq_ignore_ascii_case(region_name));
    let (place, cents) = match hit {
        Some((_, n, c)) => (n.to_string(), *c),
        None => ("United States (state unknown)".to_string(), US_AVERAGE),
    };
    Ok(Detected { rate: cents / 100.0, currency: "$".into(), place: place.clone(), note: format!("auto: {place} average, {SOURCE_SHORT}") })
}

pub fn detect() -> Result<Detected, String> {
    let url = std::env::var("WATTLITE_GEO_URL")
        .unwrap_or_else(|_| "http://ip-api.com/json/?fields=status,message,countryCode,region,regionName".into());
    let body = http::get(&url, &[], Duration::from_secs(4))?;
    if http::json_field(&body, "status").as_deref() != Some("success") {
        return Err(format!("location lookup failed: {}", http::json_field(&body, "message").unwrap_or_else(|| "no answer".into())));
    }
    let country = http::json_field(&body, "countryCode").unwrap_or_default();
    let region = http::json_field(&body, "region").unwrap_or_default();
    let region_name = http::json_field(&body, "regionName").unwrap_or_default();
    rate_for(&country, &region, &region_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn florida() {
        let d = rate_for("US", "FL", "Florida").unwrap();
        assert!((d.rate - 0.1474).abs() < 1e-9);
        assert_eq!(d.place, "Florida");
    }

    #[test]
    fn unknown_state_uses_us_average_and_foreign_errors() {
        assert!((rate_for("US", "", "").unwrap().rate - 0.1817).abs() < 1e-9);
        assert!(rate_for("CA", "ON", "Ontario").is_err());
    }

    #[test]
    fn table_complete() {
        assert_eq!(US_STATES.len(), 51);
    }
}
