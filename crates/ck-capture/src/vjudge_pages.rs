//! Which `VJudge` pages are outside the contest. An old solved problem, somebody else's run or another
//! contest is where a solution can be copied from, so opening one is flagged. Nothing is blocked.
//!
//! Read from Squid's access log. Only pages are judged (non-redirect HTML answers), so scripts,
//! pictures and the data a contest page fetches never flag. The exceptions are the data of one
//! run, the public global status data, and a submit, which are flagged whatever they answer with.
//! Only the path is read: no query, cookie or body.

use crate::http::{normalize_path_segments, path_segments_uncollapsed};
use crate::network::{parse_line, site_and_path};

/// The start of what the Hub shows.
const SAID: &str = "VJudge page outside the contest: ";
/// The Hub refuses a longer `what`.
const MAX_WHAT: usize = 80;

/// What to tell the Hub about this line of Squid's log, if it is a visit outside contest
/// `contest_id`. `own_runs` holds the run ids this stick submitted, one a line; `None` when they
/// cannot be read, and then no run is told, as any of them may be the stick's own.
pub fn vjudge_outside(line: &str, contest_id: &str, own_runs: Option<&str>) -> Option<String> {
    // Without a contest number every page would be outside.
    if contest_id.is_empty() || !contest_id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let entry = parse_line(line)?;
    // A refused request already is an alert of its own.
    if entry["result"].as_str()?.starts_with("TCP_DENIED") {
        return None;
    }
    let host = entry["host"].as_str()?.to_ascii_lowercase();
    let host = host.split(':').next()?.trim_end_matches('.');
    if host != "vjudge.net" && !host.ends_with(".vjudge.net") {
        return None;
    }
    let method = entry["method"].as_str()?;
    // Judged on the path as asked for, which never leaves this function: the log entry stars out
    // mixed-case page names.
    let url = line.split_whitespace().nth(6)?;
    let (_, asked) = site_and_path(method, url);
    let raw_parts: Vec<&str> = asked.split('/').filter(|part| !part.is_empty()).collect();
    let norm_owned = normalize_path_segments(asked);
    let norm_parts: Vec<&str> = norm_owned.iter().map(String::as_str).collect();
    let has_dot = path_segments_uncollapsed(asked)
        .iter()
        .any(|part| matches!(part.as_str(), "." | ".."));
    let own = |run: &str| own_runs.is_none_or(|runs| runs.lines().any(|line| line == run));
    let outside = match norm_parts.as_slice() {
        ["solution", "data", run, ..] => has_dot || !own(run),
        ["status", "data", ..] => true,
        ["contest", "submit", contest, ..] if method == "POST" => has_dot || *contest != contest_id,
        ["problem", "submit", ..] if method == "POST" => true,
        _ => {
            // A redirect is not a page: where it leads has a line of its own.
            let status = entry["status"].as_u64()?;
            // 304 is no redirect: the browser shows the page it kept.
            let redirect = (300..400).contains(&status) && status != 304;
            let page = !redirect && entry["type"].as_str()?.starts_with("text/html");
            page && !(allowed_page(&raw_parts, contest_id, own)
                && allowed_page(&norm_parts, contest_id, own)
                && !has_dot)
        }
    };
    if !outside {
        return None;
    }
    let mut what = format!("{SAID}{}", shown(entry["path"].as_str()?, &norm_parts));
    // Everything in it is ASCII: other path segments were starred out.
    what.truncate(MAX_WHAT);
    Some(what)
}

fn allowed_page(parts: &[&str], contest_id: &str, own: impl Fn(&str) -> bool) -> bool {
    // `/contest/1/../../problem` must not pass as a page of contest 1.
    if parts.iter().any(|part| matches!(*part, "." | "..")) {
        return false;
    }
    // Compared exactly: another spelling of a page is not a page the contest links to.
    match parts {
        // The contest is `/contest/{id}/..`, or follows one word, as in
        // `/contest/appointDescription/{id}/A` and `/contest/submit/{id}/A`.
        ["contest", rest @ ..] => rest.iter().take(2).any(|part| *part == contest_id),
        ["solution", run, ..] => own(run),
        // `description/{id}` is the statement of a contest problem, a frame of its own.
        []
        | ["login" | "favicon.ico"]
        | ["user", "login" | "logout" | "remoteAccounts", ..]
        | ["static" | "cdn-cgi", ..]
        | ["problem", "description", _] => true,
        _ => false,
    }
}

/// The page as the organizer reads it, from the path with possible tokens starred out. A problem's
/// key is public and starred only for its mixed case, so it is shown when it has the shape of one.
fn shown(starred: &str, asked: &[&str]) -> String {
    if let ["problem", key, ..] = asked
        && is_problem_key(key)
    {
        return format!("/problem/{key}");
    }
    let parts: Vec<&str> = starred.split('/').filter(|part| !part.is_empty()).collect();
    // Three parts name any page; more could carry a share code.
    let most = match parts.as_slice() {
        ["solution", "data", ..] | ["contest", "submit", ..] => 3,
        _ => 2,
    };
    let kept: Vec<&str> = parts.iter().take(most).copied().collect();
    format!("/{}", kept.join("/"))
}

/// `CodeForces-4A`, `HDU-1000`.
fn is_problem_key(key: &str) -> bool {
    key.len() <= 32
        && key.split_once('-').is_some_and(|(judge, number)| {
            let word = |text: &str| {
                !text.is_empty()
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            };
            word(judge) && word(number)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = "text/html";
    const JSON: &str = "application/json";

    fn line(method: &str, url: &str, kind: &str) -> String {
        format!("1.0 1 c TCP_MISS/200 1 {method} {url} - HIER_DIRECT/1.2.3.4 {kind}")
    }

    fn page(path: &str) -> Option<String> {
        let url = format!("https://vjudge.net{path}");
        vjudge_outside(&line("GET", &url, HTML), "872949", Some("111\n222\n"))
    }

    #[test]
    fn the_contest_and_what_it_needs_is_not_flagged() {
        for path in [
            "/",
            "/login",
            "/user/login",
            "/user/logout",
            "/user/remoteAccounts?oj=HDU",
            "/contest/872949",
            "/contest/872949/",
            "//contest//872949",
            "/contest/872949?password=x",
            "/contest/872949/problemPdf/A",
            "/contest/appointDescription/872949/A",
            "/contest/submit/872949/A",
            "/problem/description/48211?1700000000",
            "/solution/111",
            "/solution/222/",
            "/static/bundle/page.html",
            "/favicon.ico",
        ] {
            assert_eq!(page(path), None, "{path}");
        }
    }

    #[test]
    fn everything_else_is_flagged_and_tricks_do_not_pass() {
        for path in [
            "/contest",
            "/contest/871412",
            "/contest/appointDescription/871412/A",
            "/contest/871412/problem/872949",
            "/contest/8729490",
            "/contest/87294",
            "/contest/872949abc",
            "/contest/872949;x=1",
            "/contest/%38%37%32%39%34%39",
            "/Contest/872949",
            "/CONTEST/871412",
            "/contest/872949/../871412",
            "/contest/871412/../872949",
            "/contest/872949/%2e%2e/871412",
            "/static/%2e%2e/problem/CodeForces-4A",
            "/static/..;x=1/login",
            "/contest/submit/871412/A",
            "/problem",
            "/problem/CodeForces-4A",
            "/problem/CodeForces-4A/origin",
            "/%70roblem/CodeForces-4A",
            "/problem/description",
            "/problem/description/1/origin",
            "/status",
            "/user/ana",
            "/solution/333",
            "/solution/1110",
            "/article/96",
            "/staticx",
        ] {
            assert!(page(path).is_some(), "{path}");
        }
    }

    #[test]
    fn the_hub_is_told_the_page_without_query_or_share_code_and_not_too_long() {
        assert_eq!(
            page("/problem/CodeForces-4A?token=SECRET").unwrap(),
            "VJudge page outside the contest: /problem/CodeForces-4A"
        );
        assert_eq!(
            page("/solution/333/abcd").unwrap(),
            "VJudge page outside the contest: /solution/333"
        );
        assert_eq!(
            page("/contest/871412?password=SECRET").unwrap(),
            "VJudge page outside the contest: /contest/871412"
        );
        let long = page(&format!("/problem/{}", "Ab1-".repeat(40))).unwrap();
        assert!(long.len() <= MAX_WHAT, "{long}");
    }

    #[test]
    fn run_data_and_submits_are_judged_whatever_they_answer_and_other_data_never() {
        let told = |method: &str, path: &str| {
            let url = format!("https://vjudge.net{path}");
            vjudge_outside(&line(method, &url, JSON), "872949", Some("111\n"))
        };
        assert_eq!(
            told("POST", "/solution/data/333").unwrap(),
            "VJudge page outside the contest: /solution/data/333"
        );
        assert!(told("GET", "//solution/data/333/").is_some());
        assert!(told("POST", "/%73olution/data/333").is_some());
        assert!(told("POST", "/solution;x=1/data/333").is_some());
        assert!(told("GET", "/a/../solution/data/111").is_some());
        assert_eq!(told("POST", "/solution/data/111"), None);
        assert!(told("POST", "/contest/submit/871412/A").is_some());
        assert!(told("POST", "/contest/%73ubmit/871412/C").is_some());
        assert!(told("POST", "/a/../contest/submit/872949/A").is_some());
        assert!(told("POST", "/problem/submit/HDU-1000").is_some());
        assert!(told("POST", "/status/data").is_some());
        assert!(told("GET", "/status/data").is_some());
        assert_eq!(told("POST", "/contest/submit/872949/A"), None);
        for path in [
            "/contest/rank/single/871412",
            "/user/checkLogInStatus",
            "/util/serverTime",
            "/problem/CodeForces-4A",
        ] {
            assert_eq!(told("GET", path), None, "{path}");
        }
        // A POST answered with HTML for an outside page is flagged too.
        assert!(
            vjudge_outside(
                &line("POST", "https://vjudge.net/problem/CodeForces-4A", HTML),
                "872949",
                Some("111\n")
            )
            .is_some()
        );
    }

    #[test]
    fn other_sites_tunnels_refusals_and_a_stick_without_a_contest_number_are_silent() {
        let url = "https://vjudge.net/status";
        let at = |line: &str, contest: &str| vjudge_outside(line, contest, Some(""));
        assert!(at(&line("GET", url, HTML), "1").is_some());
        assert!(at(&line("GET", "https://WWW.VJudge.net./status", HTML), "1").is_some());
        for other in [
            "https://notvjudge.net/status",
            "https://vjudge.net.evil.org/status",
        ] {
            assert_eq!(at(&line("GET", other, HTML), "1"), None, "{other}");
        }
        assert_eq!(at(&line("CONNECT", "vjudge.net:443", "-"), "1"), None);
        let refused = line("GET", url, HTML).replace("TCP_MISS", "TCP_DENIED");
        assert_eq!(at(&refused, "1"), None);
        let redirected = line("GET", url, HTML).replace("/200", "/302");
        assert_eq!(at(&redirected, "1"), None);
        let kept = line("GET", url, HTML).replace("/200", "/304");
        assert!(at(&kept, "1").is_some());
        // Runs that cannot be read tell no run, and still tell other pages.
        let run = line("GET", "https://vjudge.net/solution/5", HTML);
        assert_eq!(vjudge_outside(&run, "1", None), None);
        assert!(vjudge_outside(&line("GET", url, HTML), "1", None).is_some());
        for contest in ["", "abc", "12a"] {
            assert_eq!(at(&line("GET", url, HTML), contest), None, "{contest:?}");
        }
        assert_eq!(at("not a log line", "1"), None);
    }
}
