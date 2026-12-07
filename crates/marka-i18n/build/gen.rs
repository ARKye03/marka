use std::collections::{BTreeMap, BTreeSet};

fn flatten(
    prefix: &str,
    table: &toml::Table,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    for (k, v) in table {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            toml::Value::String(s) => {
                out.insert(key, s.clone());
            }
            toml::Value::Table(t) => flatten(&key, t, out)?,
            _ => return Err(format!("{key}: value is not a string")),
        }
    }
    Ok(())
}

pub fn load(src: &str, name: &str) -> Result<BTreeMap<String, String>, String> {
    let table: toml::Table = src.parse().map_err(|e| format!("{name}: {e}"))?;
    let mut out = BTreeMap::new();
    flatten("", &table, &mut out)?;
    Ok(out)
}

fn variant(key: &str) -> String {
    key.split(['.', '_'])
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut c = s.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect()
}

fn placeholders(s: &str) -> BTreeSet<&str> {
    let mut out = BTreeSet::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else { break };
        out.insert(&after[..j]);
        rest = &after[j + 1..];
    }
    out
}

pub fn generate(en: &str, es: &str) -> Result<String, String> {
    let en = load(en, "en.toml")?;
    let es = load(es, "es.toml")?;
    if let Some(k) = en.keys().find(|k| !es.contains_key(*k)) {
        return Err(format!("{k}: missing in es.toml"));
    }
    if let Some(k) = es.keys().find(|k| !en.contains_key(*k)) {
        return Err(format!("{k}: missing in en.toml"));
    }
    let mut seen = BTreeMap::new();
    let mut variants = String::new();
    let (mut en_rows, mut es_rows) = (String::new(), String::new());
    for (k, v) in &en {
        if placeholders(v) != placeholders(&es[k]) {
            return Err(format!("{k}: placeholders differ between locales"));
        }
        let name = variant(k);
        if let Some(prev) = seen.insert(name.clone(), k) {
            return Err(format!("{k}: same variant {name} as {prev}"));
        }
        variants.push_str(&format!("    {name},\n"));
        en_rows.push_str(&format!("    {v:?},\n"));
        es_rows.push_str(&format!("    {:?},\n", es[k]));
    }
    let n = en.len();
    Ok(format!(
        "#[repr(u16)]\n#[derive(Clone, Copy, Debug, PartialEq, Eq)]\npub enum Msg {{\n{variants}}}\n\n\
         static EN: [&str; {n}] = [\n{en_rows}];\n\nstatic ES: [&str; {n}] = [\n{es_rows}];\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gen_rejects_missing_key() {
        let err = generate("a = \"x\"\nb = \"y\"", "a = \"x\"").unwrap_err();
        assert!(err.starts_with("b:"), "{err}");
    }

    #[test]
    fn gen_rejects_placeholder_mismatch() {
        let err = generate("k = \"{n} x\"", "k = \"{m} x\"").unwrap_err();
        assert!(err.starts_with("k:"), "{err}");
    }

    #[test]
    fn gen_camel_case() {
        assert_eq!(variant("a.log_out"), "ALogOut");
        let out = generate("[a]\nlog_out = \"x\"", "[a]\nlog_out = \"y\"").unwrap();
        assert!(out.contains("ALogOut,"));
    }
}
