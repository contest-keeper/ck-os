//! Tells the person at the machine that its reports are not getting through, and when they do again.

use ck_agent_uplink::Error;

/// Rounds in a row with nothing through before saying so: about two minutes, so a short drop of the
/// network says nothing.
const ROUNDS_BEFORE_SAYING: u32 = 3;

const BACK: &str = "This computer is connected to the contest server again.";

/// Whether the person at the machine has been told, so each outage is said once.
#[derive(Default)]
pub struct Notice {
    told: bool,
}

impl Notice {
    /// Called after each round. `stuck` counts the rounds in a row in which nothing got through,
    /// `error` is why the heartbeat of this one failed, and `status` asks the status page. `show`
    /// puts text on the screen; while it fails (nobody signed in yet) it is tried again.
    pub fn after_round(
        &mut self,
        stuck: u32,
        error: Option<&Error>,
        status: impl FnOnce() -> Option<bool>,
        show: impl FnOnce(&str) -> Result<(), String>,
    ) {
        if stuck == 0 {
            if self.told && show(BACK).is_ok() {
                self.told = false;
            }
            return;
        }
        if self.told || stuck < ROUNDS_BEFORE_SAYING {
            return;
        }
        // A refusal (a retired key, a contest that is over) is not a matter of being offline.
        let server_failed = match error {
            Some(Error::Unreachable(_) | Error::IncompleteReply(_)) => false,
            Some(Error::Rejected(500..=599)) => true,
            _ => return,
        };
        let cause = match status() {
            Some(false) => "The contest server is having problems.",
            Some(true) => "This computer cannot deliver its reports to the contest server.",
            None if server_failed => "The contest server is having problems.",
            None => "This computer cannot reach the contest server. Please check the network.",
        };
        let text = format!(
            "{cause} Your reports are saved on this computer and will be sent later. Please tell an organiser if this continues."
        );
        self.told = show(&text).is_ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outage_is_said_once_and_so_is_its_end() {
        let mut notice = Notice::default();
        let mut shown = Vec::new();
        let offline = Error::Unreachable("no route".to_owned());
        let mut round = |stuck, error: Option<&Error>, seen: bool| {
            notice.after_round(
                stuck,
                error,
                || None,
                |text| {
                    shown.push(text.to_owned());
                    if seen {
                        Ok(())
                    } else {
                        Err("nobody".to_owned())
                    }
                },
            );
        };
        round(1, Some(&offline), true);
        round(2, Some(&offline), true);
        // Nobody at the screen yet: tried again.
        round(3, Some(&offline), false);
        round(4, Some(&offline), true);
        round(5, Some(&offline), true);
        round(0, None, true);
        round(0, None, true);
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert!(shown[1].contains("check the network"), "{shown:?}");
        assert_eq!(shown[2], BACK);
    }

    #[test]
    fn a_refusal_is_not_called_offline_and_the_status_page_words_the_cause() {
        let mut notice = Notice::default();
        notice.after_round(
            9,
            Some(&Error::Rejected(401)),
            || panic!("not asked"),
            |_| panic!("not said"),
        );
        let mut said = String::new();
        notice.after_round(
            9,
            Some(&Error::Unreachable("timeout".to_owned())),
            || Some(false),
            |text| {
                text.clone_into(&mut said);
                Ok(())
            },
        );
        assert!(
            said.starts_with("The contest server is having problems."),
            "{said}"
        );
    }
}
