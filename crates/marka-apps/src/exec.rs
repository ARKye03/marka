/// Splits a Desktop Entry `Exec` value into argv, dropping field codes.
pub fn split_exec(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut in_quotes = false;
    let mut chars = exec.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                started = true;
            }
            '\\' if in_quotes => match chars.peek() {
                Some(&n @ ('"' | '`' | '$' | '\\')) => {
                    cur.push(n);
                    chars.next();
                    started = true;
                }
                _ => {
                    cur.push('\\');
                    started = true;
                }
            },
            '%' => match chars.next() {
                Some('%') => {
                    cur.push('%');
                    started = true;
                }
                Some(
                    'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'i' | 'c' | 'k' | 'v' | 'm',
                ) => {}
                Some(other) => {
                    cur.push('%');
                    cur.push(other);
                    started = true;
                }
                None => {
                    cur.push('%');
                    started = true;
                }
            },
            c if c.is_whitespace() && !in_quotes => {
                flush(&mut args, &mut cur, &mut started);
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if in_quotes {
        return None;
    }
    flush(&mut args, &mut cur, &mut started);
    (!args.is_empty()).then_some(args)
}

fn flush(args: &mut Vec<String>, cur: &mut String, started: &mut bool) {
    // A token made only of field codes (e.g. a bare `%U`) vanishes entirely.
    if *started {
        args.push(std::mem::take(cur));
    }
    *started = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits() {
        assert_eq!(split_exec("firefox %u").unwrap(), ["firefox"]);
        assert_eq!(
            split_exec("env FOO=1 app --x %F").unwrap(),
            ["env", "FOO=1", "app", "--x"]
        );
        assert_eq!(
            split_exec(r#""/opt/My App/bin" --flag"#).unwrap(),
            ["/opt/My App/bin", "--flag"]
        );
        assert_eq!(split_exec("echo 100%%").unwrap(), ["echo", "100%"]);
        assert_eq!(
            split_exec(r#"sh -c "echo \"hi\"""#).unwrap(),
            ["sh", "-c", r#"echo "hi""#]
        );
    }

    #[test]
    fn rejects() {
        assert!(split_exec(r#""unclosed"#).is_none());
        assert!(split_exec("   ").is_none());
        assert!(split_exec("%U").is_none());
    }

    #[test]
    fn field_code_glued_to_text_keeps_text() {
        assert_eq!(split_exec("app --file=%f").unwrap(), ["app", "--file="]);
    }
}
