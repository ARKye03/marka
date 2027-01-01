use crate::{evaluate, format_result};

/// Units are kept as typed and may not exist.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Query<'a> {
    pub amount: f64,
    pub from: &'a str,
    pub to: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Converted {
    pub value: f64,
    pub unit: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Length,
    Mass,
    Temperature,
    Volume,
    Area,
    Speed,
    Time,
    Data,
}

struct Unit {
    kind: Kind,
    symbol: &'static str,
    /// Size in the kind's base unit.
    scale: f64,
    /// Reading of this unit where the base unit reads 0.
    zero: f64,
    names: &'static [&'static str],
}

const fn unit(
    kind: Kind,
    symbol: &'static str,
    scale: f64,
    names: &'static [&'static str],
) -> Unit {
    Unit {
        kind,
        symbol,
        scale,
        zero: 0.,
        names,
    }
}

use Kind::*;

const UNITS: &[Unit] = &[
    unit(
        Length,
        "mm",
        1e-3,
        &[
            "mm",
            "millimeter",
            "millimeters",
            "millimetre",
            "millimetres",
            "milímetro",
            "milímetros",
            "milimetro",
            "milimetros",
        ],
    ),
    unit(
        Length,
        "cm",
        1e-2,
        &[
            "cm",
            "centimeter",
            "centimeters",
            "centimetre",
            "centimetres",
            "centímetro",
            "centímetros",
            "centimetro",
            "centimetros",
        ],
    ),
    unit(
        Length,
        "m",
        1.,
        &["m", "meter", "meters", "metre", "metres", "metro", "metros"],
    ),
    unit(
        Length,
        "km",
        1e3,
        &[
            "km",
            "kilometer",
            "kilometers",
            "kilometre",
            "kilometres",
            "kilómetro",
            "kilómetros",
            "kilometro",
            "kilometros",
        ],
    ),
    unit(
        Length,
        "in",
        0.0254,
        &["in", "inch", "inches", "pulgada", "pulgadas"],
    ),
    unit(Length, "ft", 0.3048, &["ft", "foot", "feet", "pie", "pies"]),
    unit(
        Length,
        "yd",
        0.9144,
        &["yd", "yard", "yards", "yarda", "yardas"],
    ),
    unit(
        Length,
        "mi",
        1609.344,
        &["mi", "mile", "miles", "milla", "millas"],
    ),
    unit(Length, "nmi", 1852., &["nmi"]),
    unit(
        Mass,
        "mg",
        1e-6,
        &["mg", "milligram", "milligrams", "miligramo", "miligramos"],
    ),
    unit(Mass, "g", 1e-3, &["g", "gram", "grams", "gramo", "gramos"]),
    unit(
        Mass,
        "kg",
        1.,
        &[
            "kg",
            "kilo",
            "kilos",
            "kilogram",
            "kilograms",
            "kilogramo",
            "kilogramos",
        ],
    ),
    unit(
        Mass,
        "t",
        1e3,
        &[
            "t",
            "ton",
            "tons",
            "tonne",
            "tonnes",
            "tonelada",
            "toneladas",
        ],
    ),
    unit(
        Mass,
        "oz",
        0.028349523125,
        &["oz", "ounce", "ounces", "onza", "onzas"],
    ),
    unit(
        Mass,
        "lb",
        0.45359237,
        &["lb", "lbs", "pound", "pounds", "libra", "libras"],
    ),
    unit(Mass, "st", 6.35029318, &["st", "stone", "stones"]),
    Unit {
        zero: 0.,
        ..unit(
            Temperature,
            "°C",
            1.,
            &[
                "c",
                "°c",
                "ºc",
                "celsius",
                "centigrade",
                "centígrado",
                "centígrados",
                "centigrado",
                "centigrados",
            ],
        )
    },
    Unit {
        zero: 32.,
        ..unit(Temperature, "°F", 5. / 9., &["f", "°f", "ºf", "fahrenheit"])
    },
    Unit {
        zero: 273.15,
        ..unit(
            Temperature,
            "K",
            1.,
            &["k", "°k", "ºk", "kelvin", "kelvins"],
        )
    },
    unit(
        Volume,
        "ml",
        1e-3,
        &[
            "ml",
            "milliliter",
            "milliliters",
            "millilitre",
            "millilitres",
            "mililitro",
            "mililitros",
        ],
    ),
    unit(
        Volume,
        "l",
        1.,
        &["l", "liter", "liters", "litre", "litres", "litro", "litros"],
    ),
    unit(Volume, "m³", 1e3, &["m3", "m³"]),
    unit(
        Volume,
        "tsp",
        0.00492892159375,
        &[
            "tsp",
            "teaspoon",
            "teaspoons",
            "cucharadita",
            "cucharaditas",
        ],
    ),
    unit(
        Volume,
        "tbsp",
        0.01478676478125,
        &[
            "tbsp",
            "tablespoon",
            "tablespoons",
            "cucharada",
            "cucharadas",
        ],
    ),
    unit(Volume, "fl oz", 0.0295735295625, &["floz"]),
    unit(
        Volume,
        "cup",
        0.2365882365,
        &["cup", "cups", "taza", "tazas"],
    ),
    unit(
        Volume,
        "pt",
        0.473176473,
        &["pt", "pint", "pints", "pinta", "pintas"],
    ),
    unit(
        Volume,
        "qt",
        0.946352946,
        &["qt", "quart", "quarts", "cuarto", "cuartos"],
    ),
    unit(
        Volume,
        "gal",
        3.785411784,
        &["gal", "gallon", "gallons", "galón", "galon", "galones"],
    ),
    unit(Area, "cm²", 1e-4, &["cm2", "cm²"]),
    unit(Area, "m²", 1., &["m2", "m²"]),
    unit(Area, "km²", 1e6, &["km2", "km²"]),
    unit(
        Area,
        "ha",
        1e4,
        &[
            "ha",
            "hectare",
            "hectares",
            "hectárea",
            "hectáreas",
            "hectarea",
            "hectareas",
        ],
    ),
    unit(Area, "ft²", 0.09290304, &["ft2", "ft²"]),
    unit(Area, "ac", 4046.8564224, &["acre", "acres", "ac"]),
    unit(Area, "mi²", 2589988.110336, &["mi2", "mi²"]),
    unit(Speed, "m/s", 1., &["m/s", "mps"]),
    unit(Speed, "km/h", 1. / 3.6, &["km/h", "kmh", "kph"]),
    unit(Speed, "mph", 0.44704, &["mph", "mi/h"]),
    unit(
        Speed,
        "kn",
        1852. / 3600.,
        &["kn", "kt", "kts", "knot", "knots", "nudo", "nudos"],
    ),
    unit(
        Time,
        "ms",
        1e-3,
        &[
            "ms",
            "millisecond",
            "milliseconds",
            "milisegundo",
            "milisegundos",
        ],
    ),
    unit(
        Time,
        "s",
        1.,
        &[
            "s", "sec", "secs", "second", "seconds", "seg", "segundo", "segundos",
        ],
    ),
    unit(
        Time,
        "min",
        60.,
        &["min", "mins", "minute", "minutes", "minuto", "minutos"],
    ),
    unit(
        Time,
        "h",
        3600.,
        &["h", "hr", "hrs", "hour", "hours", "hora", "horas"],
    ),
    unit(
        Time,
        "d",
        86400.,
        &["d", "day", "days", "día", "días", "dia", "dias"],
    ),
    unit(
        Time,
        "wk",
        604800.,
        &["week", "weeks", "wk", "semana", "semanas"],
    ),
    unit(
        Time,
        "yr",
        31557600.,
        &["year", "years", "yr", "año", "años"],
    ),
    unit(Data, "B", 1., &["b", "byte", "bytes"]),
    unit(Data, "kB", 1e3, &["kb", "kilobyte", "kilobytes"]),
    unit(Data, "MB", 1e6, &["mb", "megabyte", "megabytes"]),
    unit(Data, "GB", 1e9, &["gb", "gigabyte", "gigabytes"]),
    unit(Data, "TB", 1e12, &["tb", "terabyte", "terabytes"]),
    unit(Data, "KiB", 1024., &["kib"]),
    unit(Data, "MiB", 1048576., &["mib"]),
    unit(Data, "GiB", 1073741824., &["gib"]),
    unit(Data, "TiB", 1099511627776., &["tib"]),
    unit(Data, "bit", 0.125, &["bit", "bits"]),
    unit(Data, "kbit", 125., &["kbit", "kbits"]),
    unit(Data, "Mbit", 125e3, &["mbit", "mbits"]),
    unit(Data, "Gbit", 125e6, &["gbit", "gbits"]),
];

/// Parses `<amount> <unit> <to|in|a|en> <unit>`.
pub fn parse_query(input: &str) -> Option<Query<'_>> {
    let (rest, to) = split_last_word(input)?;
    let (rest, separator) = split_last_word(rest)?;
    if !starts_unit(to)
        || !["to", "in", "a", "en"]
            .iter()
            .any(|s| separator.eq_ignore_ascii_case(s))
    {
        return None;
    }
    let rest = rest.trim_end();
    let (_, last) = split_last_word(rest)?;
    // `evaluate` only skips ASCII spaces, and text pasted from the web has others.
    let amount = |from: &str| evaluate(rest[..rest.len() - from.len()].trim()).ok();
    let whole = starts_unit(last).then_some(last);
    let (amount, from) = [whole, glued_unit(last)]
        .into_iter()
        .flatten()
        .find_map(|from| Some((amount(from)?, from)))?;
    Some(Query { amount, from, to })
}

/// The unit at the end of a word that also holds the amount, such as `10km` or `sqrt(16)km`.
fn glued_unit(word: &str) -> Option<&str> {
    // The last digit-to-letter step, so `1e3m2` splits before `m2`.
    let at = word
        .char_indices()
        .zip(word.chars().skip(1))
        .filter(|((_, a), b)| (a.is_ascii_digit() || matches!(a, '.' | ')')) && is_unit_start(*b))
        .map(|((i, a), _)| i + a.len_utf8())
        .last()?;
    Some(&word[at..])
}

fn split_last_word(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_end();
    let at = s
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    (!s.is_empty()).then(|| s.split_at(at))
}

fn starts_unit(word: &str) -> bool {
    word.chars().next().is_some_and(is_unit_start)
}

fn is_unit_start(c: char) -> bool {
    c.is_alphabetic() || c == '°'
}

/// `None` when a unit is unknown, the kinds differ or the result overflows.
pub fn convert(q: &Query) -> Option<Converted> {
    let (from, to) = (find(q.from)?, find(q.to)?);
    if from.kind != to.kind {
        return None;
    }
    let mut value = (q.amount - from.zero) * from.scale / to.scale + to.zero;
    // Offsets leave rounding noise where the exact answer is 0, as in -459.67 °F to K.
    if from.kind == Temperature && value.abs() < 1e-9 {
        value = 0.;
    }
    value.is_finite().then_some(Converted {
        value,
        unit: to.symbol,
    })
}

fn find(name: &str) -> Option<&'static Unit> {
    let name = name.to_lowercase();
    UNITS.iter().find(|u| u.names.contains(&name.as_str()))
}

/// Whole numbers are exact; others are rounded to 6 significant digits, without trailing zeros.
pub fn format_converted(v: f64) -> String {
    // Scaling can leave a whole number off by a few units in the last place.
    let whole = v.round();
    if whole != 0. && whole.abs() < 2f64.powi(53) && (v - whole).abs() <= whole.abs() * 1e-15 {
        return format_result(whole);
    }
    format_result(format!("{v:.5e}").parse().unwrap_or(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(input: &str) -> Option<(f64, &str, &str)> {
        parse_query(input).map(|q| (q.amount, q.from, q.to))
    }

    fn run(input: &str) -> Option<String> {
        let c = convert(&parse_query(input)?)?;
        Some(format!("{} {}", format_converted(c.value), c.unit))
    }

    #[test]
    fn parses_amount_and_units() {
        for (input, want) in [
            ("10 km to mi", (10., "km", "mi")),
            ("  10   km  TO  mi ", (10., "km", "mi")),
            ("10km to mi", (10., "km", "mi")),
            ("(2+3)*2 km to mi", (10., "km", "mi")),
            ("(2 + 3)km to mi", (5., "km", "mi")),
            ("5 in in cm", (5., "in", "cm")),
            ("-40 c a f", (-40., "c", "f")),
            ("3 m2 en ft2", (3., "m2", "ft2")),
            ("3m2 to ft2", (3., "m2", "ft2")),
            ("1e3m3 to l", (1000., "m3", "l")),
            ("100km/h to mph", (100., "km/h", "mph")),
            ("20°C to °F", (20., "°C", "°F")),
            ("50 usd to uyu", (50., "usd", "uyu")),
            ("sqrt(16)km to mi", (4., "km", "mi")),
            ("2 * sqrt(16)m2 to ft2", (8., "m2", "ft2")),
            ("10\u{a0}km to mi", (10., "km", "mi")),
        ] {
            assert_eq!(parts(input), Some(want), "{input}");
        }
    }

    #[test]
    fn rejects_what_is_not_a_conversion() {
        for input in [
            "",
            "10 to 20",
            "10 km to 20",
            "python in docker",
            "km to mi",
            "10 km to",
            "10 km mi",
            "to mi",
            "1/0 km to mi",
            "2+ km to mi",
        ] {
            assert_eq!(parts(input), None, "{input}");
        }
    }

    #[test]
    fn converts() {
        for (input, want) in [
            ("10 km to mi", "6.21371 mi"),
            ("72 f in c", "22.2222 °C"),
            ("-40 c to f", "-40 °F"),
            ("0 k to c", "-273.15 °C"),
            ("32 °F to ºC", "0 °C"),
            ("-459.67 f to k", "0 K"),
            ("1 kg to lb", "2.20462 lb"),
            ("1 gal to l", "3.78541 l"),
            ("1 ha to m2", "10000 m²"),
            ("100 km/h to mph", "62.1371 mph"),
            ("90 min to h", "1.5 h"),
            ("1 year to day", "365.25 d"),
            ("1 gib to mb", "1073.74 MB"),
            ("8 mbit to mb", "1 MB"),
            ("3 pies a pulgadas", "36 in"),
            ("2 Días en HORAS", "48 h"),
            ("2 millas a metros", "3218.69 m"),
            ("1 gib to b", "1073741824 B"),
            ("1000 mi to m", "1609344 m"),
            ("5 tib to bits", "43980465111040 bit"),
            ("1 m to ft", "3.28084 ft"),
        ] {
            assert_eq!(run(input).as_deref(), Some(want), "{input}");
        }
    }

    #[test]
    fn rejects_unknown_mixed_or_overflowing() {
        for input in [
            "10 km to kg",
            "10 m to m2",
            "10 foo to mi",
            "10 km to docker",
            "1e308 km to mm",
        ] {
            assert_eq!(run(input), None, "{input}");
        }
    }

    #[test]
    fn unit_names_are_unique_and_lowercase() {
        let mut seen = std::collections::HashSet::new();
        for name in UNITS.iter().flat_map(|u| u.names) {
            assert!(seen.insert(name), "{name} is listed twice");
            assert_eq!(*name, name.to_lowercase());
        }
    }

    #[test]
    fn formats_whole_numbers_exactly_and_others_to_six_digits() {
        for (v, want) in [
            (6.2137119, "6.21371"),
            (1.50, "1.5"),
            (10000., "10000"),
            (1_234_567., "1234567"),
            (-1_234_567.000_000_000_2, "-1234567"),
            (1_234_567.8, "1234570"),
            (-0.0, "0"),
            (1. / 3., "0.333333"),
            (1e-9 / 3., "3.33333e-10"),
        ] {
            assert_eq!(format_converted(v), want);
        }
    }

    #[test]
    fn hostile_input_does_not_panic() {
        for s in [
            "😀+1",
            "２＋２",
            "é*3",
            &"9+".repeat(2500),
            &"(".repeat(5000),
        ] {
            let _ = run(s);
            let _ = run(&format!("{s} to mi"));
            let _ = run(&format!("{s} km to mi"));
            let _ = run(&format!("10 km to {s}"));
        }
    }
}
