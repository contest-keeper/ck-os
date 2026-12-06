//! The first lines of an HTTP request or response, as Squid hands them over.

/// A request or a response head. A request has a method and a target; a response has a status.
#[derive(Debug, Default, Clone)]
pub struct Head {
    pub method: String,
    pub target: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl Head {
    /// The value of the first header with this name, in any letter case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The server name without a port, in lower case. A proxy request names it in the target; a
    /// request inside a tunnel only in the `Host` header.
    pub fn host(&self) -> String {
        let authority = match self.target.split_once("://") {
            Some((_, rest)) => rest.split(['/', '?']).next().unwrap_or(""),
            None => self.header("host").unwrap_or(""),
        };
        let authority = authority.rsplit('@').next().unwrap_or("");
        let host = match authority.rsplit_once(':') {
            Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
            _ => authority,
        };
        // `codeforces.com.` is the same name; the rule compares without the dot.
        host.trim_end_matches('.').to_ascii_lowercase()
    }

    /// The path and the query, without the server.
    fn path_and_query(&self) -> &str {
        match self.target.split_once("://") {
            Some((_, rest)) => rest.find(['/', '?']).map_or("/", |at| &rest[at..]),
            None => &self.target,
        }
    }

    pub fn path(&self) -> &str {
        self.path_and_query()
            .split(['?', '#'])
            .next()
            .unwrap_or("/")
    }

    pub fn query(&self) -> &str {
        self.path_and_query()
            .split_once('?')
            .map_or("", |(_, query)| query.split('#').next().unwrap_or(""))
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decodes printable ASCII `%XX` escapes once; leaves control bytes, non-ASCII escapes, and
/// incomplete escapes literal.
fn decode_ascii_percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
        {
            let byte = (hi << 4) | lo;
            if byte.is_ascii() && !byte.is_ascii_control() {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).expect("only ASCII percent escapes were decoded")
}

/// Decodes ASCII `%XX` escapes and strips Tomcat `;...` matrix parameters per segment without
/// collapsing `.` or `..` segments.
pub(crate) fn path_segments_uncollapsed(path: &str) -> Vec<String> {
    decode_ascii_percent(path)
        .split('/')
        .map(|segment| segment.split(';').next().unwrap_or(segment))
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Normalizes a request path into segments: decodes ASCII `%XX`, strips `;...` matrix parameters
/// per segment, and collapses `.` and `..` segments.
pub(crate) fn normalize_path_segments(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    for segment in path_segments_uncollapsed(path) {
        match segment.as_str() {
            "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(segment),
        }
    }
    out
}

fn parse_headers(lines: std::str::Lines<'_>) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    headers
}

pub fn parse_request_head(bytes: &[u8]) -> Option<Head> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_ascii_uppercase();
    let target = first.next()?.to_string();
    Some(Head {
        method,
        target,
        status: 0,
        headers: parse_headers(lines),
    })
}

pub fn parse_response_head(bytes: &[u8]) -> Option<Head> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    let mut first = lines.next()?.split_whitespace();
    first
        .next()
        .filter(|version| version.starts_with("HTTP/"))?;
    let status = first.next()?.parse().ok()?;
    Some(Head {
        status,
        headers: parse_headers(lines),
        ..Head::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_request_sent_to_a_proxy() {
        let head = parse_request_head(
            b"POST https://Example.org:443/enter?a=1&b=2#x HTTP/1.1\r\nContent-Type: text/plain\r\n\r\n",
        )
        .unwrap();
        assert_eq!(head.method, "POST");
        assert_eq!(head.host(), "example.org");
        assert_eq!(head.path(), "/enter");
        assert_eq!(head.query(), "a=1&b=2");
        assert_eq!(head.header("content-type"), Some("text/plain"));
    }

    #[test]
    fn a_trailing_dot_does_not_change_the_host() {
        let head =
            parse_request_head(b"GET https://Codeforces.com.:443/a HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.host(), "codeforces.com");
    }

    #[test]
    fn reads_a_request_inside_a_tunnel_from_the_host_header() {
        let head = parse_request_head(b"GET /a/b HTTP/1.1\r\nHost: Example.org\r\n\r\n").unwrap();
        assert_eq!(head.host(), "example.org");
        assert_eq!(head.path(), "/a/b");
        assert_eq!(head.query(), "");
    }

    #[test]
    fn reads_a_response() {
        let head = parse_response_head(b"HTTP/1.1 302 Found\r\nLocation: /\r\n\r\n").unwrap();
        assert_eq!(head.status, 302);
        assert_eq!(head.header("LOCATION"), Some("/"));
        assert!(parse_response_head(b"garbage").is_none());
        assert!(parse_request_head(b"").is_none());
    }

    #[test]
    fn path_normalization_decodes_ascii_strips_matrix_and_collapses_dots() {
        assert_eq!(
            normalize_path_segments("/contest/%73ubmit/871412/C"),
            ["contest", "submit", "871412", "C"]
        );
        assert_eq!(
            normalize_path_segments("/%73olution/data/333"),
            ["solution", "data", "333"]
        );
        assert_eq!(
            normalize_path_segments("/solution;x=1/data;y=2/333"),
            ["solution", "data", "333"]
        );
        assert_eq!(
            normalize_path_segments("/solution%3Bx=1/data/333"),
            ["solution", "data", "333"]
        );
        assert_eq!(
            normalize_path_segments("/contest/872949/../871412"),
            ["contest", "871412"]
        );
        assert_eq!(
            normalize_path_segments("/a/./b/%2e%2e/c/%2e/d"),
            ["a", "c", "d"]
        );
        assert_eq!(
            normalize_path_segments("/../../solution/data/333"),
            ["solution", "data", "333"]
        );
        assert_eq!(
            path_segments_uncollapsed("/contest/872949/%2e%2e;x=1/871412"),
            ["contest", "872949", "..", "871412"]
        );
        // Incomplete, non-ASCII, and control escapes stay literal.
        assert_eq!(
            normalize_path_segments("/a/%00/%ff/%2/%zz"),
            ["a", "%00", "%ff", "%2", "%zz"]
        );
    }
}
