//! JSON, ktorý zachová poradie kľúčov aj zápis čísel. Upravujú sa ním cudzie nastavenia, tie sa nesmú inak zmeniť.

#[derive(Clone, PartialEq, Debug)]
pub enum Json {
    /// Text aj s úvodzovkami, číslo, true, false alebo null, presne ako v súbore.
    Token(String),
    List(Vec<Json>),
    Map(Vec<(String, Json)>),
}

/// Hlbšie vnorenie by mohlo pretiecť zásobník.
const DEPTH: usize = 200;

pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

fn unquote(s: &str) -> Option<String> {
    let mut it = s.strip_prefix('"')?.strip_suffix('"')?.chars();
    let mut out: Vec<u16> = Vec::new();
    while let Some(c) = it.next() {
        let c = match c {
            '\\' => match it.next()? {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'u' => {
                    let hex: String = it.by_ref().take(4).collect();
                    out.push(u16::from_str_radix(&hex, 16).ok()?);
                    continue;
                }
                c => c,
            },
            c => c,
        };
        out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    Some(String::from_utf16_lossy(&out))
}

impl Json {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim_start_matches('\u{feff}');
        let mut at = 0;
        let j = value(s, &mut at, 0)?;
        skip(s, &mut at);
        (at == s.len()).then_some(j)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        let Self::Map(m) = self else { return None };
        m.iter().find(|x| unquote(&x.0).as_deref() == Some(key)).map(|x| &x.1)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        let Self::Map(m) = self else { return None };
        m.iter_mut().find(|x| unquote(&x.0).as_deref() == Some(key)).map(|x| &mut x.1)
    }

    pub fn string(&self) -> Option<String> {
        let Self::Token(t) = self else { return None };
        unquote(t)
    }

    /// Text pod kľúčom, prázdny ak chýba.
    pub fn at(&self, key: &str) -> String {
        self.get(key).and_then(Json::string).unwrap_or_default()
    }

    pub fn is_true(&self, key: &str) -> bool {
        self.get(key) == Some(&Self::Token("true".into()))
    }

    /// Odsadenie dvomi medzerami, rovnaké používajú aj samotní agenti.
    pub fn pretty(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, Some(0));
        out + "\n"
    }

    pub fn compact(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, None);
        out
    }

    fn write(&self, out: &mut String, level: Option<usize>) {
        let inner = level.map(|l| l + 1);
        let line = |out: &mut String, level: Option<usize>| {
            if let Some(l) = level {
                out.push('\n');
                out.extend(std::iter::repeat_n("  ", l));
            }
        };
        match self {
            Self::Token(t) => out.push_str(t),
            Self::List(l) if l.is_empty() => out.push_str("[]"),
            Self::Map(m) if m.is_empty() => out.push_str("{}"),
            Self::List(l) => {
                for (i, j) in l.iter().enumerate() {
                    out.push(if i == 0 { '[' } else { ',' });
                    line(out, inner);
                    j.write(out, inner);
                }
                line(out, level);
                out.push(']');
            }
            Self::Map(m) => {
                for (i, (k, j)) in m.iter().enumerate() {
                    out.push(if i == 0 { '{' } else { ',' });
                    line(out, inner);
                    out.push_str(k);
                    out.push_str(if level.is_some() { ": " } else { ":" });
                    j.write(out, inner);
                }
                line(out, level);
                out.push('}');
            }
        }
    }
}

fn skip(s: &str, at: &mut usize) {
    *at += s[*at..].bytes().take_while(|b| b" \t\r\n".contains(b)).count();
}

fn next(s: &str, at: &mut usize) -> Option<u8> {
    skip(s, at);
    s.as_bytes().get(*at).copied()
}

fn token(s: &str, at: &mut usize) -> Option<String> {
    let rest = &s[*at..];
    let len = if rest.starts_with('"') {
        let mut escaped = false;
        let end = rest.bytes().skip(1).position(|b| {
            let end = b == b'"' && !escaped;
            escaped = b == b'\\' && !escaped;
            end
        });
        end? + 2
    } else {
        rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || b"+-.".contains(b)).count()
    };
    let t = &rest[..len];
    let number = |t: &str| t.starts_with(|c: char| c == '-' || c.is_ascii_digit()) && t.parse::<f64>().is_ok();
    let ok = matches!(t, "true" | "false" | "null") || number(t) || unquote(t).is_some();
    *at += len;
    ok.then(|| t.into())
}

fn value(s: &str, at: &mut usize, depth: usize) -> Option<Json> {
    if depth > DEPTH {
        return None;
    }
    let first = next(s, at)?;
    if first != b'[' && first != b'{' {
        return token(s, at).map(Json::Token);
    }
    let (map, end) = (first == b'{', if first == b'{' { b'}' } else { b']' });
    let (mut list, mut pairs) = (Vec::new(), Vec::new());
    *at += 1;
    if next(s, at)? == end {
        *at += 1;
    } else {
        loop {
            if map {
                let k = Some(next(s, at)?).filter(|b| *b == b'"').and_then(|_| token(s, at))?;
                Some(next(s, at)?).filter(|b| *b == b':')?;
                *at += 1;
                pairs.push((k, value(s, at, depth + 1)?));
            } else {
                list.push(value(s, at, depth + 1)?);
            }
            let b = next(s, at)?;
            *at += 1;
            if b == end {
                break;
            }
            Some(b).filter(|b| *b == b',')?;
        }
    }
    Some(if map { Json::Map(pairs) } else { Json::List(list) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_lost() {
        let s = "{\n  \"z\": 1.0,\n  \"a\": [\n    12345678901234567890,\n    \"\\u00e1\\\\\\\"\",\n    null\n  ],\n  \"e\": {},\n  \"l\": []\n}\n";
        let j = Json::parse(s).unwrap();
        assert_eq!(j.pretty(), s);
        assert_eq!(Json::parse(&j.compact()).unwrap(), j);
        let Some(Json::List(a)) = j.get("a") else { panic!() };
        assert_eq!(a[1].string().unwrap(), "á\\\"");
        assert_eq!(unquote(&quote("C:\\a \"b\"\n")).unwrap(), "C:\\a \"b\"\n");
        assert_eq!(Json::parse("\"\\ud83d\\ude00\"").unwrap().string().unwrap(), "😀");
    }

    #[test]
    fn broken_is_refused() {
        for s in ["", "{", "{\"a\":1,}", "[1 2]", "{a:1}", "// x\n{}", "{} x", "\"a", "nan", "{\"a\" 1}", "[\"a\\\"]"] {
            assert_eq!(Json::parse(s), None, "{s}");
        }
        assert_eq!(Json::parse(&"[".repeat(100_000)), None);
    }
}
