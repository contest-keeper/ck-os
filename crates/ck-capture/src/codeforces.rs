//! The Codeforces rule: tells the Hub who is logged in and what they submit.
//!
//! The proxy decrypts the traffic of the allowed sites, so a page and a form are seen as they are.
//! Only public facts leave this module: the handle, the contest, the problem, the language, and a
//! hash and a size of the source (the same code on two sticks shows without anyone's code being
//! kept). No password, cookie, token, e-mail address or source code is ever put in an event.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ck_crypto::sha256_hex;
use serde_json::json;

use crate::form::{pick, text};
use crate::{EventKind, Head, Observer, Output, Request, Response, Rule};

const SUBMIT_ACTION: &str = "submitSolutionFormSubmitted";
/// Submissions that wait for the site's answer. A contestant sends few at a time.
const MAX_PENDING: usize = 8;
/// The top of a page holds the name of the logged-in user; nothing further down is read for it.
const HEADER_LOOKAHEAD: usize = 3000;
/// Sessions whose handle is remembered. A stick has one or two; the cap only bounds what a hostile client can add.
const MAX_SESSIONS: usize = 64;

struct Pending {
    /// Who sent it: a short hash of the session cookie, never the cookie itself.
    session: String,
    path: String,
    contest_id: Option<String>,
    problem: Option<String>,
    language_id: Option<String>,
    source_sha256: Option<String>,
    /// The hash of the source after [`normalize_source`], to compare with what Codeforces shows.
    source_sha256_norm: Option<String>,
    source_bytes: usize,
    source_cut: bool,
}

/// How long an accepted submission waits for the page that tells its id before it is told without
/// one. The browser asks for that page at once, so this only matters when it never does.
const HOLD: Duration = Duration::from_secs(10);

/// An accepted submission that waits for the page of submissions, which tells its id.
struct Awaiting {
    sent: Pending,
    /// The handle of the session that sent the submit, not of whoever logged in last.
    user: Option<String>,
    /// Where the site sent the browser (the path), the only page that tells this submission's id.
    location: Option<String>,
    /// The session of the submit: only its own browser connection may read the list for the id.
    session: String,
    /// The browser asked for that page after the redirect. A response to a request made earlier
    /// may show an older list, so only this one is read for the id.
    requested: bool,
    since: Instant,
}

/// Watches Codeforces. With `observe` it also writes what the traffic looks like (see [`Observer`]).
pub struct Codeforces {
    observer: Option<Observer>,
    /// The handle each session is logged in as, by session key. Kept in memory only.
    users: HashMap<String, String>,
    pending: Vec<Pending>,
    awaiting: Option<Awaiting>,
}

impl Codeforces {
    #[must_use]
    pub fn new(observe: bool) -> Self {
        Self {
            observer: observe.then_some(Observer),
            users: HashMap::new(),
            pending: Vec::new(),
            awaiting: None,
        }
    }

    /// Tells the submission that waited too long for its id, without one.
    fn flush_stale(&mut self, now: Instant) -> Vec<Output> {
        match &self.awaiting {
            Some(waiting) if now.saturating_duration_since(waiting.since) >= HOLD => {
                self.finish_awaiting(None)
            }
            _ => Vec::new(),
        }
    }

    /// Tells the submission that waited for its id, with the id when it is known.
    fn finish_awaiting(&mut self, id: Option<u64>) -> Vec<Output> {
        self.awaiting
            .take()
            .map(|waiting| submission_event(&waiting.sent, waiting.user.as_deref(), true, id))
            .into_iter()
            .collect()
    }
}

/// The source as Codeforces shows it: one kind of line end, no trailing spaces, no trailing blank
/// lines. The Hub applies the same steps to the page it reads, so the two hashes can be compared.
fn normalize_source(source: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(source)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect();
    lines.join("\n").trim_end_matches('\n').as_bytes().to_vec()
}

/// The id of the newest submission in a page of submissions, when it is the one of `sent`.
fn newest_submission_id(page: &str, sent: &Pending) -> Option<u64> {
    const MARK: &str = "data-submission-id=\"";
    const ROW_LOOKAHEAD: usize = 4000;
    let after = page.split(MARK).nth(1)?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    let id = digits.parse().ok()?;
    let row: String = after.chars().take(ROW_LOOKAHEAD).collect();
    let row = row.split("</tr>").next().unwrap_or(&row);
    let same_problem = sent
        .problem
        .as_ref()
        .is_none_or(|problem| row.contains(&format!("/{problem}\"")));
    let same_contest = sent
        .contest_id
        .as_ref()
        .is_none_or(|contest| row.contains(&format!("/{contest}/")));
    (same_problem && same_contest).then_some(id)
}

fn submission_event(sent: &Pending, user: Option<&str>, accepted: bool, id: Option<u64>) -> Output {
    Output::Event {
        kind: EventKind::Submission,
        payload: json!({
            "platform": "codeforces",
            "username": user,
            "contest_id": sent.contest_id,
            "problem": sent.problem,
            "language": sent.language_id,
            "source_sha256": sent.source_sha256,
            "source_sha256_norm": sent.source_sha256_norm,
            "source_bytes": sent.source_bytes,
            "source_cut": sent.source_cut,
            "accepted": accepted,
            "submission_id": id,
        }),
    }
}

/// The path of a `Location` value, which is a path or a whole address; the query is left out.
fn location_path(location: &str) -> String {
    let rest = location.split_once("://").map_or(location, |(_, after)| {
        after.find('/').map_or("", |at| &after[at..])
    });
    rest.split(['?', '#']).next().unwrap_or("").to_owned()
}

/// Tells one browser session from another without keeping the cookie: the first 16 hex digits of the
/// SHA-256 of the `JSESSIONID` value. A request with no such cookie belongs to no session, so a bare `curl`
/// cannot pass for the person who is logged in.
fn session_of(head: &Head) -> Option<String> {
    let cookies = head.header("cookie")?;
    let value = cookies.split(';').find_map(|part| {
        let (name, value) = part.split_once('=')?;
        (name.trim() == "JSESSIONID").then_some(value.trim())
    })?;
    (!value.is_empty()).then(|| sha256_hex(value.as_bytes())[..16].to_owned())
}

/// The pages a submit form is posted to. A POST anywhere else (`/contest/N/my`, `/enter`) is not a submit.
fn is_submit_route(path: &str) -> bool {
    let owned = crate::http::normalize_path_segments(path);
    let parts: Vec<&str> = owned.iter().map(String::as_str).collect();
    let digits = |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    match parts.as_slice() {
        ["problemset", "submit"] => true,
        ["contest" | "gym", id, "submit"]
        | ["contest" | "gym", id, "problem", _]
        | ["problemset", "problem", id, _] => digits(id),
        _ => false,
    }
}

/// Where Codeforces sends the browser after it took a submit: the contest's own list of submissions. A redirect
/// to anything else (`https://` for the same address, `/enter`) is not a taken submit. `contest` is the contest
/// of the form, when it has one.
fn is_submission_list(path: &str, contest: Option<&str>) -> bool {
    let owned = crate::http::normalize_path_segments(path);
    let parts: Vec<&str> = owned.iter().map(String::as_str).collect();
    match parts.as_slice() {
        ["contest" | "gym", id, "my" | "status"] => contest.is_none_or(|wanted| wanted == *id),
        ["problemset", "status"] => true,
        _ => false,
    }
}

fn is_codeforces(head: &Head) -> bool {
    let host = head.host();
    host == "codeforces.com" || host.ends_with(".codeforces.com")
}

/// What a page says about its reader.
enum Reader {
    LoggedIn(String),
    Visitor,
}

/// The reader a page shows, or nothing for a page that tells nothing (a fragment, a file, an error).
fn page_reader(content_type: &str, body: &[u8]) -> Option<Reader> {
    const BLOCK: &str = "class=\"lang-chooser\"";
    const PROFILE: &str = "href=\"/profile/";
    if !content_type.to_ascii_lowercase().starts_with("text/html") {
        return None;
    }
    let page = String::from_utf8_lossy(body);
    let start = page.find(BLOCK)?;
    let header: String = page[start..].chars().take(HEADER_LOOKAHEAD).collect();
    if header.contains("href=\"/enter") {
        return Some(Reader::Visitor);
    }
    let after = header.split(PROFILE).nth(1)?;
    let handle: String = after
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(32)
        .collect();
    (!handle.is_empty()).then_some(Reader::LoggedIn(handle))
}

/// A submission form posts to the problem's page or to a submit page, with this action field.
fn submission_from(request: &Request) -> Option<Pending> {
    let head = &request.head;
    if head.method != "POST" || !is_codeforces(head) || !is_submit_route(head.path()) {
        return None;
    }
    // No session cookie: nobody is logged in on this connection, so it is not a submit of the person at the stick.
    let session = session_of(head)?;
    let content_type = head.header("content-type").unwrap_or("");
    let fields = pick(
        content_type,
        &request.body,
        &[
            "action",
            "contestId",
            "submittedProblemIndex",
            "programTypeId",
            "source",
            "sourceFile",
        ],
    );
    if text(&fields, "action").as_deref() != Some(SUBMIT_ACTION) {
        // A body cut by the preview before the action field is not seen as a submission.
        if request.body_truncated && !request.body.is_empty() {
            tracing::debug!("a POST to codeforces was cut before its action field; not recorded");
        }
        return None;
    }
    // The code is in a text field or in an uploaded file.
    let source = fields
        .iter()
        .find(|(name, value)| (name == "source" || name == "sourceFile") && !value.is_empty())
        .map(|(_, value)| value.as_slice());
    let path = head.path();
    Some(Pending {
        session,
        path: path.to_owned(),
        contest_id: text(&fields, "contestId").or_else(|| contest_of_path(path)),
        problem: text(&fields, "submittedProblemIndex"),
        language_id: text(&fields, "programTypeId"),
        source_sha256: source.map(sha256_hex),
        // A cut source cannot match the whole one, so it gets no comparable hash.
        source_sha256_norm: source
            .filter(|_| !request.body_truncated)
            .map(|code| sha256_hex(&normalize_source(code))),
        source_bytes: source.map_or(0, <[u8]>::len),
        source_cut: request.body_truncated,
    })
}

/// 2285 in `/contest/2285/problem/A`, `/contest/2285/submit` and `/problemset/problem/2285/A`.
fn contest_of_path(path: &str) -> Option<String> {
    let owned = crate::http::normalize_path_segments(path);
    let parts: Vec<&str> = owned.iter().map(String::as_str).collect();
    let id = match parts.as_slice() {
        ["contest" | "gym", id, ..] | ["problemset", "problem", id, ..] => *id,
        _ => return None,
    };
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_owned())
}

impl Rule for Codeforces {
    fn on_request(&mut self, request: &Request) -> Vec<Output> {
        let mut outputs = match &mut self.observer {
            Some(observer) => observer.on_request(request),
            None => Vec::new(),
        };
        if let Some(submission) = submission_from(request) {
            // A new submit before the page of submissions: the earlier one is told without an id.
            outputs.extend(self.finish_awaiting(None));
            self.pending
                .retain(|old| old.path != submission.path || old.session != submission.session);
            if self.pending.len() >= MAX_PENDING {
                self.pending.remove(0);
            }
            self.pending.push(submission);
        }
        if request.head.method == "GET"
            && is_codeforces(&request.head)
            && let Some(waiting) = &mut self.awaiting
            && waiting.location.as_deref() == Some(request.head.path())
            && session_of(&request.head).as_deref() == Some(waiting.session.as_str())
        {
            waiting.requested = true;
        }
        outputs
    }

    fn on_idle(&mut self) -> Vec<Output> {
        self.flush_stale(Instant::now())
    }

    fn on_response(&mut self, request: &Head, response: &Response) -> Vec<Output> {
        let mut outputs = match &mut self.observer {
            Some(observer) => observer.on_response(request, response),
            None => Vec::new(),
        };
        if !is_codeforces(request) {
            return outputs;
        }
        let session = session_of(request);
        if request.method == "POST"
            && let Some(at) = self
                .pending
                .iter()
                .position(|p| p.path == request.path() && Some(&p.session) == session.as_ref())
        {
            let sent = self.pending.remove(at);
            // The site answers a taken submission with a redirect to the contest's own list of submissions. A
            // redirect anywhere else (plain http to https, a sign-in page) is a submit the site did not take.
            let location = response.head.header("location").map(location_path);
            let taken = response.status / 100 == 3
                && location
                    .as_deref()
                    .is_some_and(|to| is_submission_list(to, sent.contest_id.as_deref()));
            let user = self.users.get(&sent.session).cloned();
            if taken {
                outputs.extend(self.finish_awaiting(None));
                self.awaiting = Some(Awaiting {
                    session: sent.session.clone(),
                    sent,
                    user,
                    location,
                    requested: false,
                    since: Instant::now(),
                });
            } else {
                outputs.push(submission_event(&sent, user.as_deref(), false, None));
            }
            return outputs;
        }
        let content_type = response.head.header("content-type").unwrap_or("");
        if request.method == "GET"
            && content_type.to_ascii_lowercase().starts_with("text/html")
            && let Some(waiting) = &self.awaiting
            // Only the page of the session that submitted can answer: another connection's page says nothing about it.
            && session.as_ref() == Some(&waiting.session)
        {
            // Only the page the site redirected to tells the id; any other page means it was missed.
            let id = (waiting.requested && waiting.location.as_deref() == Some(request.path()))
                .then(|| {
                    newest_submission_id(&String::from_utf8_lossy(&response.body), &waiting.sent)
                })
                .flatten();
            outputs.extend(self.finish_awaiting(id));
        }
        let (Some(key), Some(reader)) = (session, page_reader(content_type, &response.body)) else {
            return outputs;
        };
        match reader {
            Reader::LoggedIn(handle) if self.users.get(&key) != Some(&handle) => {
                if self.users.len() >= MAX_SESSIONS
                    && !self.users.contains_key(&key)
                    && let Some(old) = self.users.keys().next().cloned()
                {
                    self.users.remove(&old);
                }
                self.users.insert(key, handle.clone());
                outputs.push(Output::Event {
                    kind: EventKind::Login,
                    payload: json!({ "platform": "codeforces", "username": handle }),
                });
            }
            // Logged out: the next login, even of the same person, is told again.
            Reader::Visitor => {
                self.users.remove(&key);
            }
            Reader::LoggedIn(_) => {}
        }
        outputs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_request_head, parse_response_head};

    const NO_EVENTS: [serde_json::Value; 0] = [];

    fn events(outputs: Vec<Output>) -> Vec<serde_json::Value> {
        outputs
            .into_iter()
            .filter_map(|output| match output {
                Output::Event { payload, .. } => Some(payload),
                Output::Note(_) => None,
            })
            .collect()
    }

    fn page(body: &str) -> (Head, Response) {
        let request = parse_request_head(
            format!(
                "GET https://codeforces.com/ HTTP/1.1\r\nCookie: JSESSIONID={PASSWORD}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let response = Response {
            status: 200,
            head: parse_response_head(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n")
                .unwrap(),
            body: body.as_bytes().to_vec(),
            body_truncated: false,
        };
        (request, response)
    }

    const LOGGED_IN: &str = "<div class=\"lang-chooser\"><a href=\"?locale=en\">en</a>\
        <a href=\"/profile/ana_2\" class=\"rated-user\">ana_2</a> | <a href=\"/settings/general\">Settings</a>\
        | <a href=\"/logout\">Logout</a></div>";
    const LOGGED_OUT: &str = "<div class=\"lang-chooser\"><a href=\"/enter?back=%2F\">Enter</a> | \
        <a href=\"/register\">Register</a></div><a href=\"/profile/tourist\">tourist</a>";

    #[test]
    fn a_login_is_told_once_and_again_after_a_logout() {
        let mut rule = Codeforces::new(false);
        let (request, in_page) = page(LOGGED_IN);
        let first = events(rule.on_response(&request, &in_page));
        assert_eq!(
            first,
            [json!({"platform": "codeforces", "username": "ana_2"})]
        );
        assert_eq!(events(rule.on_response(&request, &in_page)), NO_EVENTS);

        let (_, out_page) = page(LOGGED_OUT);
        assert_eq!(events(rule.on_response(&request, &out_page)), NO_EVENTS);
        assert_eq!(events(rule.on_response(&request, &in_page)).len(), 1);
    }

    #[test]
    fn a_visitor_page_with_other_profile_links_is_not_a_login() {
        let mut rule = Codeforces::new(false);
        let (request, out_page) = page(LOGGED_OUT);
        assert_eq!(events(rule.on_response(&request, &out_page)), NO_EVENTS);
        assert!(rule.users.is_empty());
    }

    #[test]
    fn other_sites_and_other_content_are_ignored() {
        let mut rule = Codeforces::new(false);
        let (_, in_page) = page(LOGGED_IN);
        let other = parse_request_head(b"GET https://example.org/ HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(events(rule.on_response(&other, &in_page)), NO_EVENTS);
        let (request, mut css) = page(LOGGED_IN);
        css.head =
            parse_response_head(b"HTTP/1.1 200 OK\r\nContent-Type: text/css\r\n\r\n").unwrap();
        assert_eq!(events(rule.on_response(&request, &css)), NO_EVENTS);
    }

    const PASSWORD: &str = "hunter2-pass";
    const TOKEN: &str = "tok3n-value-xyz";

    fn submit(path: &str, code: &str) -> (Request, Head) {
        let body = format!(
            "--b\r\nContent-Disposition: form-data; name=\"csrf_token\"\r\n\r\n{TOKEN}\r\n\
--b\r\nContent-Disposition: form-data; name=\"action\"\r\n\r\n{SUBMIT_ACTION}\r\n\
--b\r\nContent-Disposition: form-data; name=\"contestId\"\r\n\r\n2285\r\n\
--b\r\nContent-Disposition: form-data; name=\"submittedProblemIndex\"\r\n\r\nB\r\n\
--b\r\nContent-Disposition: form-data; name=\"programTypeId\"\r\n\r\n54\r\n\
--b\r\nContent-Disposition: form-data; name=\"source\"\r\n\r\n{code}\r\n--b--\r\n"
        );
        let head = parse_request_head(
            format!(
                "POST https://codeforces.com{path}?csrf_token={TOKEN} HTTP/1.1\r\n\
                 Content-Type: multipart/form-data; boundary=b\r\nCookie: JSESSIONID={PASSWORD}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let request = Request {
            head: head.clone(),
            body: body.into_bytes(),
            body_truncated: false,
        };
        (request, head)
    }

    fn redirect(to: &str) -> Response {
        Response {
            status: 302,
            head: parse_response_head(
                format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\n\r\n").as_bytes(),
            )
            .unwrap(),
            body: Vec::new(),
            body_truncated: false,
        }
    }

    fn answer(status: u16) -> Response {
        Response {
            status,
            head: parse_response_head(format!("HTTP/1.1 {status} X\r\n\r\n").as_bytes()).unwrap(),
            body: Vec::new(),
            body_truncated: false,
        }
    }

    #[test]
    fn a_taken_submission_is_told_with_its_facts_and_never_its_code_or_secrets() {
        let mut rule = Codeforces::new(false);
        let (request, in_page) = page(LOGGED_IN);
        let _ = rule.on_response(&request, &in_page);

        let (post, head) = submit("/contest/2285/problem/B", "int main() { return 0; }");
        assert_eq!(rule.on_request(&post), Vec::<Output>::new());
        // The redirect alone tells nothing yet: the page of submissions follows with the id.
        assert_eq!(
            events(rule.on_response(
                &head,
                &redirect("https://codeforces.com/contest/2285/my?x=1")
            )),
            NO_EVENTS
        );
        let (request, list) = my_page(&my_row(245_000_123, "/contest/2285/problem/B"));
        follow(&mut rule, &request);
        let told = events(rule.on_response(&request, &list));
        assert_eq!(told.len(), 1);
        let event = &told[0];
        assert_eq!(event["username"], "ana_2");
        assert_eq!(event["contest_id"], "2285");
        assert_eq!(event["problem"], "B");
        assert_eq!(event["language"], "54");
        assert_eq!(event["accepted"], true);
        assert_eq!(event["submission_id"], 245_000_123);
        assert_eq!(event["source_bytes"], 24);
        assert_eq!(
            event["source_sha256"],
            sha256_hex(b"int main() { return 0; }")
        );
        let line = event.to_string();
        for secret in [PASSWORD, TOKEN, "int main"] {
            assert!(!line.contains(secret), "{secret} leaked into {line}");
        }
    }

    fn my_row(id: u64, problem_link: &str) -> String {
        format!(
            "<table><tr data-submission-id=\"{id}\"><td><a href=\"{problem_link}\">B</a></td></tr>\
             <tr data-submission-id=\"1\"><td><a href=\"/contest/2285/problem/A\">A</a></td></tr></table>"
        )
    }

    fn my_page(body: &str) -> (Head, Response) {
        let request = parse_request_head(
            format!(
                "GET https://codeforces.com/contest/2285/my HTTP/1.1\r\nCookie: JSESSIONID={PASSWORD}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let response = Response {
            status: 200,
            head: parse_response_head(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n")
                .unwrap(),
            body: body.as_bytes().to_vec(),
            body_truncated: false,
        };
        (request, response)
    }

    /// The browser asks for the page the site redirected to.
    fn follow(rule: &mut Codeforces, head: &Head) {
        let request = Request {
            head: head.clone(),
            body: Vec::new(),
            body_truncated: false,
        };
        let _ = rule.on_request(&request);
    }

    #[test]
    fn an_answer_to_a_request_made_before_the_redirect_gives_no_id() {
        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/problem/B", "x");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        // The page was asked for before the submit and answers only now, with an older list.
        let (request, stale) = my_page(&my_row(5, "/contest/2285/problem/B"));
        let told = events(rule.on_response(&request, &stale));
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["submission_id"], serde_json::Value::Null);
    }

    #[test]
    fn the_id_of_another_problem_is_not_taken() {
        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/problem/B", "x");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let (request, list) = my_page(&my_row(9, "/contest/2285/problem/C"));
        follow(&mut rule, &request);
        let told = events(rule.on_response(&request, &list));
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["submission_id"], serde_json::Value::Null);
        assert_eq!(told[0]["accepted"], true);
    }

    #[test]
    fn a_page_other_than_the_redirect_target_never_gives_an_id() {
        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/problem/B", "x");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        // Everyone's status page, whose newest row is another person's submission to the same problem.
        let request = parse_request_head(
            format!(
                "GET https://codeforces.com/contest/2285/status HTTP/1.1\r\nCookie: JSESSIONID={PASSWORD}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let (_, status_page) = my_page(&my_row(77, "/contest/2285/problem/B"));
        let told = events(rule.on_response(&request, &status_page));
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["submission_id"], serde_json::Value::Null);
    }

    #[test]
    fn a_submission_that_waits_too_long_is_told_without_an_id() {
        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/problem/B", "x");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let since = rule.awaiting.as_ref().expect("waiting").since;
        assert_eq!(events(rule.flush_stale(since + HOLD / 2)), NO_EVENTS);
        let told = events(rule.flush_stale(since + HOLD));
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["submission_id"], serde_json::Value::Null);
        assert_eq!(
            events(rule.flush_stale(since + HOLD)),
            NO_EVENTS,
            "told once"
        );
    }

    #[test]
    fn a_new_submit_tells_the_earlier_one_without_an_id() {
        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/problem/B", "first");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let (again, _) = submit("/contest/2285/problem/B", "second");
        let told = events(rule.on_request(&again));
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["source_bytes"], 5);
        assert_eq!(told[0]["submission_id"], serde_json::Value::Null);
    }

    #[test]
    fn a_page_without_submissions_tells_the_submission_without_an_id() {
        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/problem/B", "x");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let (request, other) = page("<html>no table</html>");
        let told = events(rule.on_response(&request, &other));
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["submission_id"], serde_json::Value::Null);
    }

    #[test]
    fn the_comparable_hash_ignores_line_ends_and_trailing_blanks() {
        let unix = normalize_source(b"int main() {\n  return 0;\n}\n");
        let windows = normalize_source(b"int main() {  \r\n  return 0;\t\r\n}\r\n\r\n");
        assert_eq!(unix, windows);
        assert_eq!(unix, b"int main() {\n  return 0;\n}");

        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/problem/B", "a\r\nb\r\n");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let (request, other) = page("<html></html>");
        let told = events(rule.on_response(&request, &other));
        assert_eq!(told[0]["source_sha256_norm"], sha256_hex(b"a\nb"));
    }

    #[test]
    fn a_refused_submission_is_told_as_not_accepted_and_only_once() {
        let mut rule = Codeforces::new(false);
        let (post, head) = submit("/contest/2285/submit", "x");
        let _ = rule.on_request(&post);
        let told = events(rule.on_response(&head, &answer(200)));
        assert_eq!(told[0]["accepted"], false);
        assert_eq!(told[0]["username"], serde_json::Value::Null);
        assert_eq!(events(rule.on_response(&head, &answer(200))), NO_EVENTS);
    }

    #[test]
    fn a_post_without_the_submit_action_is_not_a_submission() {
        let mut rule = Codeforces::new(false);
        let head = parse_request_head(
            b"POST https://codeforces.com/enter HTTP/1.1\r\n\
              Content-Type: application/x-www-form-urlencoded\r\n\r\n",
        )
        .unwrap();
        let request = Request {
            head: head.clone(),
            body: format!("action=enter&handleOrEmail=ana%40example.org&password={PASSWORD}")
                .into_bytes(),
            body_truncated: false,
        };
        let _ = rule.on_request(&request);
        assert_eq!(events(rule.on_response(&head, &answer(302))), NO_EVENTS);
    }

    #[test]
    fn the_contest_comes_from_the_path_when_the_form_has_none() {
        assert_eq!(
            contest_of_path("/contest/2285/problem/A").as_deref(),
            Some("2285")
        );
        assert_eq!(
            contest_of_path("/problemset/problem/1/A").as_deref(),
            Some("1")
        );
        assert_eq!(contest_of_path("/contest/abc/submit"), None);
        assert_eq!(contest_of_path("/enter"), None);
        assert_eq!(
            contest_of_path("/%63ontest/2285;x=1/problem/A").as_deref(),
            Some("2285")
        );
        assert_eq!(
            contest_of_path("/contest/1/../2285/submit").as_deref(),
            Some("2285")
        );
        assert!(is_submit_route("/contest/2285/%73ubmit"));
        assert!(is_submit_route("/contest/2285/submit;x=1"));
        assert!(is_submit_route("/contest/1/../2285/submit"));
    }

    /// A POST the way `curl` sends it: same form fields, the cookie is the caller's choice.
    fn forged(url: &str, cookie: Option<&str>) -> (Request, Head) {
        let cookie = cookie.map_or(String::new(), |value| {
            format!("Cookie: JSESSIONID={value}\r\n")
        });
        let head = parse_request_head(
            format!(
                "POST {url} HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\n{cookie}\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let body = format!(
            "action={SUBMIT_ACTION}&contestId=2285&submittedProblemIndex=B&programTypeId=54&source=x"
        );
        let request = Request {
            head: head.clone(),
            body: body.into_bytes(),
            body_truncated: false,
        };
        (request, head)
    }

    #[test]
    fn a_post_without_the_session_cookie_is_never_a_submission() {
        let mut rule = Codeforces::new(false);
        let (request, in_page) = page(LOGGED_IN);
        let _ = rule.on_response(&request, &in_page);
        let (post, head) = forged("http://codeforces.com/contest/2285/submit", None);
        assert_eq!(rule.on_request(&post), Vec::<Output>::new());
        assert_eq!(
            events(rule.on_response(&head, &redirect("https://codeforces.com/contest/2285/my"))),
            NO_EVENTS
        );
        assert!(rule.awaiting.is_none());
    }

    #[test]
    fn a_redirect_that_is_not_the_contests_list_is_not_a_taken_submission() {
        // Plain http answers every POST with a redirect to https: that is not the site taking a submit.
        for to in [
            "https://codeforces.com/contest/2285/submit",
            "/enter?back=%2Fcontest%2F2285%2Fsubmit",
            "/contest/1/my",
        ] {
            let mut rule = Codeforces::new(false);
            let (request, in_page) = page(LOGGED_IN);
            let _ = rule.on_response(&request, &in_page);
            let (post, head) = forged("http://codeforces.com/contest/2285/submit", Some(PASSWORD));
            let _ = rule.on_request(&post);
            let told = events(rule.on_response(&head, &redirect(to)));
            assert_eq!(told.len(), 1, "{to}");
            assert_eq!(told[0]["accepted"], false, "{to}");
            assert!(rule.awaiting.is_none(), "{to}");
        }
    }

    #[test]
    fn a_post_to_the_list_of_submissions_is_not_a_submit_form() {
        // The forged submit that borrows the real list page to pick up a real submission id.
        let mut rule = Codeforces::new(false);
        let (request, in_page) = page(LOGGED_IN);
        let _ = rule.on_response(&request, &in_page);
        let (post, head) = forged("https://codeforces.com/contest/2285/my", Some(PASSWORD));
        assert_eq!(rule.on_request(&post), Vec::<Output>::new());
        assert_eq!(
            events(rule.on_response(&head, &redirect("/contest/2285/my"))),
            NO_EVENTS
        );
        assert!(rule.awaiting.is_none());
    }

    #[test]
    fn each_session_has_its_own_handle() {
        let mut rule = Codeforces::new(false);
        let (request, in_page) = page(LOGGED_IN);
        let _ = rule.on_response(&request, &in_page);
        // A second connection that logs in as somebody else does not rename the first one.
        let other = parse_request_head(
            b"GET https://codeforces.com/ HTTP/1.1\r\nCookie: JSESSIONID=another-session\r\n\r\n",
        )
        .unwrap();
        let other_page = LOGGED_IN.replace("ana_2", "bob_7");
        let (_, bob_page) = page(&other_page);
        assert_eq!(events(rule.on_response(&other, &bob_page)).len(), 1);

        let (post, head) = submit("/contest/2285/problem/B", "x");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let told = events(rule.flush_stale(Instant::now() + HOLD * 2));
        assert_eq!(told[0]["username"], "ana_2");
    }

    #[test]
    fn a_session_the_stick_never_saw_log_in_has_no_name() {
        let mut rule = Codeforces::new(false);
        let (request, in_page) = page(LOGGED_IN);
        let _ = rule.on_response(&request, &in_page);
        let (post, head) = forged(
            "https://codeforces.com/contest/2285/submit",
            Some("unknown-session"),
        );
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let told = events(rule.flush_stale(Instant::now() + HOLD * 2));
        assert_eq!(told[0]["username"], serde_json::Value::Null);
    }

    #[test]
    fn another_sessions_list_page_gives_no_id() {
        let mut rule = Codeforces::new(false);
        let (request, in_page) = page(LOGGED_IN);
        let _ = rule.on_response(&request, &in_page);
        let (post, head) = submit("/contest/2285/problem/B", "x");
        let _ = rule.on_request(&post);
        let _ = rule.on_response(&head, &redirect("/contest/2285/my"));
        let other = parse_request_head(
            b"GET https://codeforces.com/contest/2285/my HTTP/1.1\r\nCookie: JSESSIONID=another-session\r\n\r\n",
        )
        .unwrap();
        follow(&mut rule, &other);
        let (_, list) = my_page(&my_row(99, "/contest/2285/problem/B"));
        // Not the submitter's connection: nothing is learned and the submission keeps waiting.
        assert_eq!(events(rule.on_response(&other, &list)), NO_EVENTS);
        assert!(rule.awaiting.is_some());
    }

    #[test]
    fn the_session_cookie_is_hashed_and_only_the_known_routes_are_submit_forms() {
        let head =
            parse_request_head(b"GET / HTTP/1.1\r\nCookie: a=1; JSESSIONID=abc; b=2\r\n\r\n")
                .unwrap();
        let key = session_of(&head).expect("a session");
        assert_eq!(key.len(), 16);
        assert!(!key.contains("abc"));
        let none = parse_request_head(b"GET / HTTP/1.1\r\nCookie: a=1\r\n\r\n").unwrap();
        assert_eq!(session_of(&none), None);
        let empty = parse_request_head(b"GET / HTTP/1.1\r\nCookie: JSESSIONID=\r\n\r\n").unwrap();
        assert_eq!(session_of(&empty), None);
        for path in [
            "/contest/1/submit",
            "/contest/1/problem/A",
            "/gym/9/submit",
            "/problemset/submit",
            "/problemset/problem/1/A",
        ] {
            assert!(is_submit_route(path), "{path}");
        }
        for path in [
            "/",
            "/enter",
            "/contest/1/my",
            "/contest/x/submit",
            "/contest/1/status",
            "/contest/1/problem",
        ] {
            assert!(!is_submit_route(path), "{path}");
        }
        assert!(is_submission_list("/contest/7/my", Some("7")));
        assert!(!is_submission_list("/contest/7/my", Some("8")));
        assert!(is_submission_list("/problemset/status", Some("8")));
        assert!(!is_submission_list("/contest/7/standings", None));
    }
}
