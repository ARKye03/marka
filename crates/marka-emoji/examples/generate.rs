//! Builds `data/emoji.tsv`; the README lists the input files.

use std::collections::HashMap;
use std::error::Error;
use std::fs;

use serde_json::Value;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Annotation {
    name: String,
    keywords: String,
}

type Annotations = HashMap<String, Annotation>;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [emoji_test, en, en_derived, es, es_derived, out] = args.as_slice() else {
        return Err("usage: generate EMOJI_TEST EN EN_DERIVED ES ES_DERIVED OUT".into());
    };
    let en = annotations(en, en_derived)?;
    let es = annotations(es, es_derived)?;

    let mut tsv = String::new();
    for emoji in emoji(&fs::read_to_string(emoji_test)?)? {
        let (en, es) = (lookup(&en, &emoji)?, lookup(&es, &emoji)?);
        let columns = [&emoji, &en.name, &es.name, &en.keywords, &es.keywords];
        if columns.iter().any(|c| c.contains(['\t', '\n'])) {
            return Err(format!("{emoji}: tab or newline in the annotations").into());
        }
        tsv.push_str(&columns.map(String::as_str).join("\t"));
        tsv.push('\n');
    }
    fs::write(out, tsv)?;
    Ok(())
}

/// The fully-qualified emoji without a skin tone, in file order.
fn emoji(emoji_test: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for line in emoji_test.lines() {
        let Some((code_points, rest)) = line.split_once(';') else {
            continue;
        };
        if line.starts_with('#') || !rest.trim_start().starts_with("fully-qualified") {
            continue;
        }
        let emoji = code_points
            .split_whitespace()
            .map(|hex| Ok(char::try_from(u32::from_str_radix(hex, 16)?)?))
            .collect::<Result<String>>()?;
        if !emoji.contains(|c| ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)) {
            out.push(emoji);
        }
    }
    Ok(out)
}

fn annotations(full: &str, derived: &str) -> Result<Annotations> {
    let mut out = Annotations::new();
    for (path, root) in [(full, "annotations"), (derived, "annotationsDerived")] {
        let json: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
        let entries = json[root]["annotations"]
            .as_object()
            .ok_or_else(|| format!("{path}: no {root}.annotations"))?;
        for (emoji, entry) in entries {
            let Some(name) = entry["tts"][0].as_str() else {
                continue;
            };
            let keywords: Vec<&str> = entry["default"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if keywords.iter().any(|k| k.contains('|')) {
                return Err(format!("{path}: {emoji} has a keyword with `|`").into());
            }
            let annotation = Annotation {
                name: name.to_owned(),
                keywords: keywords.join("|"),
            };
            out.insert(emoji.clone(), annotation);
        }
    }
    Ok(out)
}

fn lookup<'a>(annotations: &'a Annotations, emoji: &str) -> Result<&'a Annotation> {
    annotations
        .get(emoji)
        .or_else(|| annotations.get(&emoji.replace('\u{FE0F}', "")))
        .ok_or_else(|| format!("{emoji}: no annotation").into())
}
