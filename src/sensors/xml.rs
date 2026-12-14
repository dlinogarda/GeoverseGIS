//! A deliberately small XML reader for satellite metadata.
//!
//! Sentinel-2 metadata is machine-generated, namespace-heavy, and always
//! well-formed. What is needed from it is a few dozen scalar values and two
//! or three short lists — not a document model. So rather than take on an XML
//! dependency, this is a single-pass tokeniser that yields elements with
//! their local name, attributes, text, and ancestor path.
//!
//! What it does *not* do, stated plainly so nobody relies on it: no DTDs, no
//! entity definitions, no namespace resolution (prefixes are stripped, not
//! resolved), no CDATA beyond passing it through, and no validation. It is
//! for reading known products, not arbitrary XML.

/// One element occurrence found during a scan.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// Local name with any namespace prefix removed.
    pub name: String,
    /// Slash-separated local names of the ancestors, outermost first,
    /// excluding this element.
    pub path: String,
    /// Attributes as (name, value), prefixes stripped.
    pub attrs: Vec<(String, String)>,
    /// Concatenated direct text content, entity-decoded and trimmed.
    pub text: String,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Full path including this element's own name.
    pub fn full_path(&self) -> String {
        if self.path.is_empty() {
            self.name.clone()
        } else {
            format!("{}/{}", self.path, self.name)
        }
    }
}

/// Walk every element in a document, calling `visit` on each as it closes.
pub fn for_each_element(xml: &str, mut visit: impl FnMut(&Element)) {
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    let mut stack: Vec<(String, String, Vec<(String, String)>)> = Vec::new();
    // Text accumulated for the element currently open at each depth.
    let mut text_stack: Vec<String> = Vec::new();

    while i < bytes.len() {
        match bytes[i] {
            b'<' => {
                // Skip comments, declarations, processing instructions.
                if xml[i..].starts_with("<!--") {
                    i = xml[i..].find("-->").map_or(bytes.len(), |o| i + o + 3);
                    continue;
                }
                if xml[i..].starts_with("<![CDATA[") {
                    let end = xml[i..].find("]]>").map_or(bytes.len(), |o| i + o);
                    if let Some(t) = text_stack.last_mut() {
                        t.push_str(&xml[i + 9..end.min(bytes.len())]);
                    }
                    i = (end + 3).min(bytes.len());
                    continue;
                }
                if xml[i..].starts_with("<?") || xml[i..].starts_with("<!") {
                    i = xml[i..].find('>').map_or(bytes.len(), |o| i + o + 1);
                    continue;
                }

                let Some(close_rel) = xml[i..].find('>') else {
                    break;
                };
                let close = i + close_rel;
                let inner = &xml[i + 1..close];

                if let Some(end_name) = inner.strip_prefix('/') {
                    // Closing tag: emit the element.
                    let name = local_name(end_name.trim());
                    // Tolerate mismatched nesting by unwinding to the match.
                    if let Some(pos) = stack.iter().rposition(|(n, _, _)| *n == name) {
                        while stack.len() > pos + 1 {
                            emit(&mut stack, &mut text_stack, &mut visit);
                        }
                        emit(&mut stack, &mut text_stack, &mut visit);
                    }
                } else {
                    let self_closing = inner.ends_with('/');
                    let body = inner.trim_end_matches('/').trim();
                    let (raw_name, rest) = split_name(body);
                    let name = local_name(raw_name);
                    let attrs = parse_attrs(rest);
                    let path = stack
                        .iter()
                        .map(|(n, _, _)| n.as_str())
                        .collect::<Vec<_>>()
                        .join("/");
                    stack.push((name, path, attrs));
                    text_stack.push(String::new());
                    if self_closing {
                        emit(&mut stack, &mut text_stack, &mut visit);
                    }
                }
                i = close + 1;
            }
            _ => {
                let next = xml[i..].find('<').map_or(bytes.len(), |o| i + o);
                if let Some(t) = text_stack.last_mut() {
                    t.push_str(&xml[i..next]);
                }
                i = next;
            }
        }
    }
    // Unclosed elements still carry usable values.
    while !stack.is_empty() {
        emit(&mut stack, &mut text_stack, &mut visit);
    }
}

fn emit(
    stack: &mut Vec<(String, String, Vec<(String, String)>)>,
    text_stack: &mut Vec<String>,
    visit: &mut impl FnMut(&Element),
) {
    if let Some((name, path, attrs)) = stack.pop() {
        let text = text_stack.pop().unwrap_or_default();
        visit(&Element {
            name,
            path,
            attrs,
            text: decode_entities(text.trim()),
        });
    }
}

fn split_name(body: &str) -> (&str, &str) {
    match body.find(|c: char| c.is_ascii_whitespace()) {
        Some(p) => (&body[..p], &body[p..]),
        None => (body, ""),
    }
}

/// Strip a namespace prefix: `n1:Product_Info` becomes `Product_Info`.
fn local_name(qname: &str) -> String {
    qname.rsplit(':').next().unwrap_or(qname).to_string()
}

fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if start == i {
            break;
        }
        let key = local_name(&s[start..i]);
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            out.push((key, String::new()));
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        let value = if quote == b'"' || quote == b'\'' {
            i += 1;
            let vs = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let v = &s[vs..i.min(s.len())];
            i += 1;
            v
        } else {
            let vs = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &s[vs..i.min(s.len())]
        };
        out.push((key, decode_entities(value)));
    }
    out
}

/// Decode the five predefined XML entities and numeric character references.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let Some(semi) = tail.find(';').filter(|p| *p <= 10) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Collect every element whose local name matches, anywhere in the document.
pub fn find_all(xml: &str, name: &str) -> Vec<Element> {
    let mut out = Vec::new();
    for_each_element(xml, |e| {
        if e.name == name {
            out.push(e.clone());
        }
    });
    out
}

/// Text of the first element with this local name.
pub fn find_text(xml: &str, name: &str) -> Option<String> {
    let mut found = None;
    for_each_element(xml, |e| {
        if found.is_none() && e.name == name && !e.text.is_empty() {
            found = Some(e.text.clone());
        }
    });
    found
}

/// Parse the first element with this name as a number.
pub fn find_f64(xml: &str, name: &str) -> Option<f64> {
    find_text(xml, name)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nested_text_and_paths() {
        let xml = r#"<root><a><b>hello</b><b>world</b></a></root>"#;
        let bs = find_all(xml, "b");
        assert_eq!(bs.len(), 2);
        assert_eq!(bs[0].text, "hello");
        assert_eq!(bs[1].text, "world");
        assert_eq!(bs[0].path, "root/a");
        assert_eq!(bs[0].full_path(), "root/a/b");
    }

    #[test]
    fn strips_namespace_prefixes() {
        let xml = r#"<n1:Level-2A_User_Product xmlns:n1="x">
            <n1:General_Info><PRODUCT_URI>S2A_MSIL2A.SAFE</PRODUCT_URI></n1:General_Info>
        </n1:Level-2A_User_Product>"#;
        assert_eq!(
            find_text(xml, "PRODUCT_URI").as_deref(),
            Some("S2A_MSIL2A.SAFE")
        );
        let root = find_all(xml, "Level-2A_User_Product");
        assert_eq!(root.len(), 1);
        assert_eq!(
            find_all(xml, "General_Info")[0].path,
            "Level-2A_User_Product"
        );
    }

    #[test]
    fn reads_attributes_including_prefixed_and_unquoted() {
        let xml = r#"<v band_id="4" unit='none' n1:kind=x><BOA>-1000</BOA></v>"#;
        let v = &find_all(xml, "v")[0];
        assert_eq!(v.attr("band_id"), Some("4"));
        assert_eq!(v.attr("BAND_ID"), Some("4"), "lookup is case-insensitive");
        assert_eq!(v.attr("unit"), Some("none"));
        assert_eq!(v.attr("kind"), Some("x"));
        assert_eq!(v.attr("missing"), None);
    }

    #[test]
    fn handles_self_closing_and_empty_elements() {
        let xml = r#"<a><empty/><also></also><with attr="1"/></a>"#;
        assert_eq!(find_all(xml, "empty").len(), 1);
        assert_eq!(find_all(xml, "also").len(), 1);
        assert_eq!(find_all(xml, "with")[0].attr("attr"), Some("1"));
    }

    #[test]
    fn skips_declarations_comments_and_pis() {
        let xml = r#"<?xml version="1.0"?>
            <!-- a comment with <fake> tags -->
            <?pi target?>
            <!DOCTYPE root>
            <root><v>7</v></root>"#;
        assert_eq!(find_f64(xml, "v"), Some(7.0));
        assert!(find_all(xml, "fake").is_empty());
    }

    #[test]
    fn decodes_entities() {
        let xml = r#"<a><t>R&amp;D &lt;tag&gt; &quot;q&quot; &apos;a&apos; &#65;&#x42;</t></a>"#;
        assert_eq!(
            find_text(xml, "t").as_deref(),
            Some(r#"R&D <tag> "q" 'a' AB"#)
        );
    }

    #[test]
    fn leaves_lone_ampersands_alone() {
        let xml = "<a><t>100 &amp; rising, 50 & falling</t></a>";
        assert_eq!(
            find_text(xml, "t").as_deref(),
            Some("100 & rising, 50 & falling")
        );
    }

    #[test]
    fn passes_cdata_through() {
        let xml = "<a><t><![CDATA[raw <xml> & stuff]]></t></a>";
        assert_eq!(find_text(xml, "t").as_deref(), Some("raw <xml> & stuff"));
    }

    #[test]
    fn survives_mismatched_nesting() {
        // Malformed, but must not hang or panic.
        let xml = "<a><b><c>x</b></a>";
        let found = find_text(xml, "c");
        assert_eq!(found.as_deref(), Some("x"));
    }

    #[test]
    fn survives_truncated_documents() {
        for xml in ["<a><b>val", "<a><b", "<", "", "<a attr=\"unclosed"] {
            // The only requirement is termination without panic.
            let _ = find_all(xml, "b");
        }
        assert_eq!(find_text("<a><b>val", "b").as_deref(), Some("val"));
    }

    #[test]
    fn parses_numbers_and_rejects_non_numbers() {
        let xml = "<a><n>1.5e3</n><m>not a number</m></a>";
        assert_eq!(find_f64(xml, "n"), Some(1500.0));
        assert_eq!(find_f64(xml, "m"), None);
        assert_eq!(find_f64(xml, "absent"), None);
    }

    #[test]
    fn finds_all_occurrences_in_document_order() {
        let xml =
            r#"<L><V band_id="0">-1000</V><V band_id="1">-1000</V><V band_id="2">-1000</V></L>"#;
        let vs = find_all(xml, "V");
        assert_eq!(vs.len(), 3);
        let ids: Vec<_> = vs.iter().filter_map(|v| v.attr("band_id")).collect();
        assert_eq!(ids, vec!["0", "1", "2"]);
    }
}
