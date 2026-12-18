//! The last seconds of the screen, one picture a second, kept in memory only. An alert takes the picture
//! from the moment the firewall saw the request: a picture taken after the alert arrives shows the
//! browser's error page or whatever came next, not what the contestant did.

use std::collections::VecDeque;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ck_protocol::Timestamp;
use time::OffsetDateTime;

/// Pictures kept: the alert path can fall this far behind (a slow upload of the last alert) and still
/// find its moment. About 200 KB each at full size.
const KEEP: usize = 15;
/// A picture further than this from the moment is not a picture of it.
const NEAR: time::Duration = time::Duration::seconds(3);
/// More than this without a whole picture is not the helper's output: dropped, so memory stays capped.
const MAX_PENDING: usize = 8 << 20;

type Frame = (Timestamp, Vec<u8>);

#[derive(Default)]
pub struct Frames(Mutex<VecDeque<Frame>>);

impl Frames {
    /// Starts taking pictures from a thread of its own. Without a screen it tries again every few seconds.
    pub fn start() -> Arc<Self> {
        let frames = Arc::new(Self::default());
        let kept = Arc::clone(&frames);
        let spawned = std::thread::Builder::new().spawn(move || {
            loop {
                kept.follow();
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        if let Err(error) = spawned {
            tracing::warn!("alert pictures will be taken late: {error}");
        }
        frames
    }

    /// The picture of the screen at `at`, and when it was taken.
    pub fn at(&self, at: Timestamp) -> Option<Frame> {
        let frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pick(&frames, at).cloned()
    }

    fn push(&self, frame: Frame) {
        let mut frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if frames.len() >= KEEP {
            frames.pop_front();
        }
        frames.push_back(frame);
    }

    /// Reads the helper's pictures until it ends (no screen yet, the screen changed size).
    fn follow(&self) {
        // Lowest priority, like the recorder: a late picture is better than a slower contest. Full size, as the
        // alert picture always was, so the address bar stays readable.
        let child = Command::new("nice")
            .args(["-n", "19", "/usr/local/bin/ck-screenshot", "--every-second"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                tracing::debug!("cannot start the screen pictures: {error}");
                return;
            }
        };
        if let Some(mut out) = child.stdout.take() {
            let mut pending = Vec::new();
            let mut chunk = vec![0; 64 * 1024];
            while let Ok(read) = out.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                pending.extend_from_slice(&chunk[..read]);
                let now = Timestamp::from(OffsetDateTime::now_utc());
                for jpeg in split_jpegs(&mut pending) {
                    self.push((now, jpeg));
                }
                if pending.len() > MAX_PENDING {
                    pending.clear();
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The last picture taken at or before `at`, which shows what was on the screen when it happened; else
/// the first one after it. None that is near enough: `None`.
fn pick(frames: &VecDeque<Frame>, at: Timestamp) -> Option<&Frame> {
    let at = at.as_offset_date_time();
    let before = frames
        .iter()
        .rev()
        .find(|(taken, _)| taken.as_offset_date_time() <= at)
        .filter(|(taken, _)| at - taken.as_offset_date_time() <= NEAR);
    before.or_else(|| {
        frames
            .iter()
            .find(|(taken, _)| taken.as_offset_date_time() > at)
            .filter(|(taken, _)| taken.as_offset_date_time() - at <= NEAR)
    })
}

/// Takes the whole JPEGs off the front of `pending`; what comes before a start marker is dropped.
// shortcut: ends a picture at the first FF D9, which ffmpeg's mjpeg never writes inside one (its
// entropy data stuffs every FF); walk the marker segments if another encoder is ever used.
fn split_jpegs(pending: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    loop {
        let Some(start) = pending.windows(2).position(|w| w == [0xFF, 0xD8]) else {
            // Keep a last FF: it may be the first half of a start marker.
            let keep = usize::from(pending.last() == Some(&0xFF));
            pending.drain(..pending.len() - keep);
            return found;
        };
        pending.drain(..start);
        let Some(end) = pending[2..].windows(2).position(|w| w == [0xFF, 0xD9]) else {
            return found;
        };
        found.push(pending.drain(..end + 4).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from(OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(seconds))
    }

    fn frames(times: &[i64]) -> VecDeque<Frame> {
        times
            .iter()
            .map(|&t| (at(t), vec![u8::try_from(t).expect("small")]))
            .collect()
    }

    #[test]
    fn the_picture_is_the_last_one_before_the_moment() {
        let frames = frames(&[10, 11, 12, 13]);
        assert_eq!(pick(&frames, at(12)).map(|f| f.0), Some(at(12)));
        let half =
            Timestamp::from(at(12).as_offset_date_time() + time::Duration::milliseconds(900));
        assert_eq!(pick(&frames, half).map(|f| f.0), Some(at(12)));
        // Before the first picture: the first one after, if near.
        assert_eq!(pick(&frames, at(8)).map(|f| f.0), Some(at(10)));
    }

    #[test]
    fn a_picture_far_from_the_moment_is_none() {
        let frames = frames(&[10, 11]);
        assert_eq!(pick(&frames, at(20)), None);
        assert_eq!(pick(&frames, at(2)), None);
        assert_eq!(pick(&VecDeque::new(), at(10)), None);
    }

    #[test]
    fn only_old_pictures_are_dropped() {
        let kept = Frames::default();
        for t in 0..20 {
            kept.push((at(t), vec![0]));
        }
        // 0 to 4 are gone, so the nearest to 4 is 5.
        assert_eq!(kept.at(at(4)).map(|f| f.0), Some(at(5)));
        assert_eq!(kept.at(at(19)).map(|f| f.0), Some(at(19)));
    }

    #[test]
    fn whole_pictures_are_cut_from_the_stream_and_junk_is_dropped() {
        let one = [0xFF, 0xD8, 1, 2, 0xFF, 0xD9];
        let two = [0xFF, 0xD8, 0xFF, 0xD9];
        let mut pending = vec![7, 7];
        pending.extend_from_slice(&one);
        pending.extend_from_slice(&two);
        pending.extend_from_slice(&[0xFF, 0xD8, 9]);
        assert_eq!(split_jpegs(&mut pending), vec![one.to_vec(), two.to_vec()]);
        // The half picture waits for the rest.
        assert_eq!(pending, [0xFF, 0xD8, 9]);
        pending.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(split_jpegs(&mut pending).len(), 1);
        assert_eq!(pending.len(), 0);
        // Hostile input: no start marker, a lone FF at the end, an end marker with no start.
        let mut junk = vec![0xFF, 0xD9, 0, 0xFF];
        assert_eq!(split_jpegs(&mut junk).len(), 0);
        assert_eq!(junk, [0xFF]);
        assert_eq!(split_jpegs(&mut Vec::new()).len(), 0);
    }
}
