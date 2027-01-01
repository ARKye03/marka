//! Daily exchange rates from ExchangeRate-API's open endpoint, cached on disk.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The provider's terms require showing this wherever its rates appear.
pub const ATTRIBUTION: &str = "Rates By Exchange Rate API";

const URL: &str = "https://open.er-api.com/v6/latest/USD";
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: u64 = 1024 * 1024;
const BASE: &str = "USD";
/// Seconds; the service blocks a client for this long once it goes over the limit.
const RETRY_AFTER: u64 = 20 * 60;

/// Every code the service returns, sorted.
#[rustfmt::skip]
const CURRENCIES: &[&str] = &[
    "AED", "AFN", "ALL", "AMD", "ANG", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM",
    "BBD", "BDT", "BGN", "BHD", "BIF", "BMD", "BND", "BOB", "BRL", "BSD", "BTN",
    "BWP", "BYN", "BZD", "CAD", "CDF", "CHF", "CLF", "CLP", "CNH", "CNY", "COP",
    "CRC", "CUP", "CVE", "CZK", "DJF", "DKK", "DOP", "DZD", "EGP", "ERN", "ETB",
    "EUR", "FJD", "FKP", "FOK", "GBP", "GEL", "GGP", "GHS", "GIP", "GMD", "GNF",
    "GTQ", "GYD", "HKD", "HNL", "HRK", "HTG", "HUF", "IDR", "ILS", "IMP", "INR",
    "IQD", "IRR", "ISK", "JEP", "JMD", "JOD", "JPY", "KES", "KGS", "KHR", "KID",
    "KMF", "KRW", "KWD", "KYD", "KZT", "LAK", "LBP", "LKR", "LRD", "LSL", "LYD",
    "MAD", "MDL", "MGA", "MKD", "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK",
    "MXN", "MYR", "MZN", "NAD", "NGN", "NIO", "NOK", "NPR", "NZD", "OMR", "PAB",
    "PEN", "PGK", "PHP", "PKR", "PLN", "PYG", "QAR", "RON", "RSD", "RUB", "RWF",
    "SAR", "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE", "SLL", "SOS", "SRD",
    "SSP", "STN", "SYP", "SZL", "THB", "TJS", "TMT", "TND", "TOP", "TRY", "TTD",
    "TVD", "TWD", "TZS", "UAH", "UGX", "USD", "UYU", "UZS", "VES", "VND", "VUV",
    "WST", "XAF", "XCD", "XCG", "XDR", "XOF", "XPF", "YER", "ZAR", "ZMW", "ZWG",
    "ZWL",
];

/// Saved in the service's own format, so the cache goes through the same checks as a download.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    result: String,
    #[serde(rename = "time_last_update_unix")]
    updated: u64,
    #[serde(rename = "time_next_update_unix")]
    next_update: u64,
    base_code: String,
    #[serde(rename = "rates")]
    per_usd: HashMap<String, f64>,
}

impl Rates {
    pub fn parse(json: &str) -> Result<Self, String> {
        let rates: Self = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if rates.result != "success" {
            return Err(format!("result is {:?}", rates.result));
        }
        if rates.base_code != BASE {
            return Err(format!("base is {:?}", rates.base_code));
        }
        match rates
            .per_usd
            .iter()
            .find(|(_, rate)| !rate.is_finite() || **rate <= 0.)
        {
            Some((code, rate)) => Err(format!("rate for {code} is {rate}")),
            None => Ok(rates),
        }
    }

    /// `None` when there is no usable cache.
    pub fn load(path: &Path) -> Option<Self> {
        let json = match std::fs::read_to_string(path) {
            Ok(json) => json,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => {
                log::warn!("exchange rates {}: {e}", path.display());
                return None;
            }
        };
        Self::parse(&json)
            .inspect_err(|e| log::warn!("exchange rates {}: {e}", path.display()))
            .ok()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        write(path, &serde_json::to_vec(self)?)
    }

    /// Parses a download and caches it. A bad one leaves the cached file alone.
    pub fn store(json: &str, path: &Path) -> Result<Self, String> {
        let rates = Self::parse(json)?;
        if let Err(e) = rates.save(path) {
            log::warn!("save exchange rates {}: {e}", path.display());
        }
        Ok(rates)
    }

    /// When the service last updated these rates, in unix seconds.
    pub fn updated(&self) -> u64 {
        self.updated
    }

    /// `None` when a currency is missing or the result overflows.
    pub fn convert(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        let rate = |code: &str| self.per_usd.get(&code.to_ascii_uppercase());
        let value = amount / rate(from)? * rate(to)?;
        value.is_finite().then_some(value)
    }
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = OsString::from(path);
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// The time saved by `save_last_try`, in unix seconds. `None` when missing or unreadable.
pub fn load_last_try(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Saved so a restart still waits before asking the service again.
pub fn save_last_try(path: &Path, at: u64) -> io::Result<()> {
    write(path, at.to_string().as_bytes())
}

pub fn is_currency(code: &str) -> bool {
    CURRENCIES.iter().any(|c| c.eq_ignore_ascii_case(code))
}

/// All times in unix seconds.
pub fn should_fetch(rates: Option<&Rates>, last_try: Option<u64>, now: u64) -> bool {
    // `abs_diff`, so a clock set back doesn't block downloads until it catches up.
    last_try.is_none_or(|tried| now.abs_diff(tried) >= RETRY_AFTER)
        && rates.is_none_or(|rates| now >= rates.next_update)
}

/// Downloads the whole table as JSON. Blocks for up to 10 s.
pub fn fetch() -> Result<String, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .https_only(true)
        .build()
        .new_agent();
    let mut response = agent.get(URL).call().map_err(|e| e.to_string())?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../testdata/latest.json");
    const UPDATED: u64 = 1_798_761_751;
    const NEXT: u64 = 1_798_849_821;

    fn sample() -> Rates {
        Rates::parse(SAMPLE).unwrap()
    }

    fn close(got: Option<f64>, want: f64) {
        let got = got.unwrap();
        assert!((got - want).abs() < 1e-9, "{got} != {want}");
    }

    #[test]
    fn parses_the_sample() {
        let rates = sample();
        assert_eq!(rates.updated(), UPDATED);
        close(rates.convert(2., "USD", "BRL"), 11.43448);
    }

    #[test]
    fn rejects_bad_downloads() {
        let with_uyu = |rate: &str| SAMPLE.replace("\"UYU\": 40", &format!("\"UYU\": {rate}"));
        for (what, json) in [
            ("failed", SAMPLE.replace("success", "error")),
            ("no rates", SAMPLE.replace("\"rates\"", "\"other\"")),
            ("other base", SAMPLE.replace("\"USD\",", "\"EUR\",")),
            ("zero", with_uyu("0")),
            ("negative", with_uyu("-40")),
            ("infinite", with_uyu("1e999")),
            ("null", with_uyu("null")),
            ("html", "<html>429</html>".to_owned()),
            ("empty", String::new()),
        ] {
            assert_ne!(json, SAMPLE, "{what}");
            assert!(Rates::parse(&json).is_err(), "{what}");
        }
    }

    #[test]
    fn converts_through_usd() {
        let rates = sample();
        close(rates.convert(50., "USD", "UYU"), 2000.);
        close(rates.convert(40., "uyu", "Eur"), 0.8);
        close(rates.convert(-3., "eur", "EUR"), -3.);
        assert_eq!(rates.convert(1., "usd", "xyz"), None);
        assert_eq!(rates.convert(1., "xyz", "usd"), None);
        assert_eq!(rates.convert(1e308, "usd", "uyu"), None);
    }

    #[test]
    fn knows_the_service_currencies() {
        for code in ["usd", "UYU", "Ars", "brl", "EUR", "zwl", "aed"] {
            assert!(is_currency(code), "{code}");
        }
        for word in ["", "km", "docker", "xyz", "usdd", "$"] {
            assert!(!is_currency(word), "{word}");
        }
    }

    #[test]
    fn fetches_when_missing_or_outdated() {
        let rates = sample();
        assert!(should_fetch(None, None, UPDATED));
        assert!(!should_fetch(Some(&rates), None, NEXT - 1));
        assert!(should_fetch(Some(&rates), None, NEXT));
    }

    #[test]
    fn waits_twenty_minutes_between_tries() {
        let rates = sample();
        for rates in [None, Some(&rates)] {
            let tried = NEXT + 5;
            assert!(!should_fetch(rates, Some(tried), tried));
            assert!(!should_fetch(rates, Some(tried), tried + 1199));
            assert!(should_fetch(rates, Some(tried), tried + 1200));
        }
        // The clock was set back an hour after the last try.
        assert!(should_fetch(None, Some(NEXT), NEXT - 3600));
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marka/rates.json");
        assert_eq!(Rates::load(&path), None);
        sample().save(&path).unwrap();
        assert_eq!(Rates::load(&path), Some(sample()));
        assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 1);
        std::fs::write(&path, "{").unwrap();
        assert_eq!(Rates::load(&path), None);
    }

    #[test]
    fn last_try_survives_and_bad_files_count_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marka/rates.try");
        assert_eq!(load_last_try(&path), None);
        save_last_try(&path, NEXT).unwrap();
        assert_eq!(load_last_try(&path), Some(NEXT));
        std::fs::write(&path, "soon").unwrap();
        assert_eq!(load_last_try(&path), None);
    }

    #[test]
    fn bad_download_keeps_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rates.json");
        assert_eq!(Rates::store(SAMPLE, &path), Ok(sample()));
        let saved = std::fs::read(&path).unwrap();
        assert!(Rates::store("<html>", &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        assert_eq!(Rates::load(&path), Some(sample()));
    }

    #[test]
    fn a_cache_that_cannot_be_written_still_gives_rates() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert_eq!(Rates::store(SAMPLE, &file.join("rates.json")), Ok(sample()));
    }
}
