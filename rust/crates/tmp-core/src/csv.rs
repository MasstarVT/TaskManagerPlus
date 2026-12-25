//! Shared quoted-CSV line splitter (port of Common/CsvLine.cs).

/// Splits one CSV line into its fields, honoring double-quote wrapping and doubled
/// quotes inside a quoted field. Always returns at least one field.
pub fn split(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_quotes {
            if c == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    current.push('"');
                    i += 1;
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
        i += 1;
    }
    fields.push(current);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_empty_lines() {
        assert_eq!(split(""), vec![""]);
        assert_eq!(split("a,b,c"), vec!["a", "b", "c"]);
        assert_eq!(split("a,,c"), vec!["a", "", "c"]);
    }

    #[test]
    fn quoted_fields_with_commas_and_escaped_quotes() {
        assert_eq!(
            split(r#""C:\Program Files, Inc\app.exe","Display ""Name"", v2",third"#),
            vec![
                r#"C:\Program Files, Inc\app.exe"#,
                r#"Display "Name", v2"#,
                "third"
            ]
        );
    }

    #[test]
    fn driverquery_style_output() {
        let line = r#""Npcap Packet Driver (NPCAP)","C:\WINDOWS\system32\DRIVERS\npcap.sys","Running""#;
        assert_eq!(
            split(line),
            vec![
                "Npcap Packet Driver (NPCAP)",
                r#"C:\WINDOWS\system32\DRIVERS\npcap.sys"#,
                "Running"
            ]
        );
    }
}
