use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ck_agent_config::{Root, boot_secret_path, read_boot_secret};
use ck_protocol::{
    ENROL_SECRET_ID, EVENT_SIGNATURE_DOMAIN, KEY_HEADER, KEY_OFFLINE, KEY_ONLINE,
    MAX_OFFLINE_BOOTS, Refusal, SECRET_ID_HEADER, SESSION_PATH, SESSION_SIGNATURE_DOMAIN,
    SIGNATURE_HEADER, SIGNATURE_VERSION_HEADER, SIGNATURE_VERSION_TAGGED, SessionReply,
    SessionRequest, SignedCommand, StickId, Timestamp, is_valid_boot_id, is_valid_sha256,
};
use serde::{Deserialize, Serialize};
use ureq::http::request::Builder;

use crate::{Error, Queue, Uplink, accepted_body, boot, duplicate_event};

const RETRY: Duration = Duration::from_secs(60);
const MAX_BOOT_PROBES: usize = 2;
const RUNTIME_DIR: &str = "run/ck-session";

/// Keys shared with the upload service and kept across uplink restarts by /run.
#[derive(Deserialize, Serialize)]
pub(crate) struct BootSigner {
    pub(crate) secret_id: String,
    next_secret_id: Option<String>,
    config_sha256: String,
    boot_id: String,
    key: [u8; 32],
}

#[derive(Deserialize, Serialize)]
pub(crate) struct ReportSignature {
    pub(crate) secret_id: String,
    online: bool,
    signature: String,
    /// Signed behind a domain tag (version 2). A signature queued before this field existed
    /// reads as false and goes out as version 1, which is what it is.
    #[serde(default, skip_serializing_if = "is_false")]
    tagged: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if signature
fn is_false(value: &bool) -> bool {
    !value
}

impl ReportSignature {
    pub(crate) fn headers(&self, builder: Builder) -> Builder {
        let builder = if self.tagged {
            builder.header(SIGNATURE_VERSION_HEADER, SIGNATURE_VERSION_TAGGED)
        } else {
            builder
        };
        builder
            .header(SECRET_ID_HEADER, &self.secret_id)
            .header(
                KEY_HEADER,
                if self.online { KEY_ONLINE } else { KEY_OFFLINE },
            )
            .header(SIGNATURE_HEADER, &self.signature)
    }
}

impl BootSigner {
    fn offline(uplink: &Uplink, boot_id: &str) -> Self {
        Self {
            secret_id: uplink.session_secret_id.clone(),
            next_secret_id: None,
            config_sha256: uplink.settings_sha256.clone(),
            boot_id: boot_id.to_owned(),
            key: *ck_crypto::offline_boot_key(
                &uplink.config.token,
                &uplink.config.stick_id,
                boot_id,
            )
            .expose(),
        }
    }

    /// An empty `domain` signs version 1 (the Hub's chunk, status and complete requests); a
    /// report names its own tag.
    pub(crate) fn sign(&self, domain: &[u8], body: &[u8]) -> ReportSignature {
        ReportSignature {
            secret_id: self.secret_id.clone(),
            online: self.next_secret_id.is_some(),
            signature: ck_crypto::sign_tagged(domain, &self.key, body),
            tagged: !domain.is_empty(),
        }
    }

    pub(crate) fn verify_command(&self, signed: &SignedCommand) -> Result<(), Refusal> {
        if signed.tagged_signature.as_ref().is_some_and(|signature| {
            ck_crypto::verify_tagged(
                ck_protocol::COMMAND_SIGNATURE_DOMAIN,
                &self.key,
                &signed.command.canonical_bytes(),
                signature,
            )
        }) {
            Ok(())
        } else {
            // The Hub only signs boot-keyed commands under the command domain.
            Err(Refusal::BadSignature)
        }
    }

    fn save(&self, root: &Path, stick: &StickId) -> io::Result<()> {
        let path = runtime_file(root, stick, self.next_secret_id.is_some());
        write_private(
            &path,
            &serde_json::to_vec(self).expect("a boot signer serializes"),
        )
    }

    pub(crate) fn matches_config(&self, hash: &str) -> bool {
        self.config_sha256 == hash
    }

    pub(crate) fn online(&self) -> bool {
        self.next_secret_id.is_some()
    }

    pub(crate) fn load(root: &Path, stick: &StickId, boot_id: &str) -> Option<Self> {
        let read = |online| -> Option<Self> {
            let bytes = fs::read(runtime_file(root, stick, online)).ok()?;
            let signer: Self = serde_json::from_slice(&bytes).ok()?;
            (signer.boot_id == boot_id
                && signer.online() == online
                && is_valid_sha256(&signer.config_sha256))
            .then_some(signer)
        };
        if let Some(signer) = read(true) {
            let path = boot_secret_path(&Root::new(root), &signer.config_sha256);
            // After a kill before the rename, the candidate key is still uncommitted.
            if let Ok((id, _)) = read_boot_secret(&path)
                && signer.next_secret_id.as_deref() == Some(id.as_str())
            {
                return Some(signer);
            }
        }
        read(false)
    }
}

fn runtime_file(root: &Path, stick: &StickId, online: bool) -> PathBuf {
    let mode = if online { KEY_ONLINE } else { KEY_OFFLINE };
    root.join(RUNTIME_DIR).join(format!("{stick}-{mode}.json"))
}

/// Removes the staging files a kill between write and rename left behind. One holds the next live
/// secret, which must not stay on flash; the credential it would replace is still the valid one.
/// /run is empty after a reboot, so the lock file is created here. Skipped while another process
/// rotates.
///
/// Deleting a staged next secret loses nothing: the Hub has not seen it used, and the stick then
/// restarts on the old secret and a new boot id. The Hub's lost-reply rule (`stick_sessions.rs`,
/// test `a_reply_lost_to_a_power_cut_is_recovered_on_the_next_boot_until_the_next_secret_is_used`)
/// answers that request with the same next secret, for the same machine fingerprint, until the next
/// secret is used. The stick uses it only after the rename, so it is unused. A stick that is then
/// started on other hardware is flagged as a clone, as after any lost reply.
pub(crate) fn clear_stale_staging(root: &Path, stick: &StickId, settings_sha256: &str) {
    let guard = || -> io::Result<File> {
        let folder = root.join(RUNTIME_DIR);
        fs::create_dir_all(&folder)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join("upload.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        Ok(lock)
    };
    let Ok(_lock) = guard() else {
        return;
    };
    let secret = boot_secret_path(&Root::new(root), settings_sha256);
    for online in [true, false] {
        remove_staged(&runtime_file(root, stick, online).with_extension("pending"));
    }
    // Any settings hash: an older one may have been interrupted too.
    for entry in secret
        .parent()
        .and_then(|folder| fs::read_dir(folder).ok())
        .into_iter()
        .flatten()
        .flatten()
    {
        if entry.path().extension().is_some_and(|ext| ext == "pending") {
            remove_staged(&entry.path());
        }
    }
}

fn remove_staged(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != ErrorKind::NotFound
    {
        tracing::warn!(?path, "a stale staging file could not be removed: {error}");
    }
}

impl Uplink {
    /// Called by the reporting loop before its first heartbeat and when its retry is due.
    pub fn maintain_session(
        &mut self,
        queue: Option<&Queue>,
        now: Timestamp,
        started: Instant,
    ) -> Result<(), Error> {
        if !is_valid_boot_id(&self.boot_id)
            || self.session.as_ref().is_some_and(BootSigner::online)
            || self.session_retry.is_some_and(|retry| started < retry)
        {
            return Ok(());
        }
        let Some(url) = self.address(SESSION_PATH) else {
            return Ok(());
        };
        if self.enrolment_pending()? {
            return Err(Error::EnrolmentPending);
        }
        self.session_retry = Some(started + RETRY);
        // A legacy upload and the first rotation must not authenticate concurrently.
        let _uploads = self.lock_session()?;
        if self.session_secret_id != ENROL_SECRET_ID {
            self.use_offline_key()?;
        }
        // The probes wait on the network up to 5 s each, so producers are not held for them.
        if let Some(queue) = queue {
            self.bind_overflow_boots(queue)?;
        }
        // A queue producer could otherwise create a historical gap during the snapshot. The lock
        // now covers the one rotation request and the install, not the probes.
        let _queue_lock = queue.map(Queue::lock).transpose()?;
        let reply = self.rotate_with_history(queue, &url, now);
        match reply {
            Ok(reply) => {
                let result = self.install_session(reply);
                if result.is_err() {
                    self.use_offline_key()?;
                }
                result
            }
            // An older Hub has no session endpoint. Keep its original token signatures.
            Err(Error::Rejected(404))
                if self.session.is_none() && self.session_secret_id == ENROL_SECRET_ID =>
            {
                Ok(())
            }
            Err(error) => {
                self.use_offline_key()?;
                Err(error)
            }
        }
    }

    pub fn session_wait(&self, now: Instant, wait: Duration) -> Duration {
        if self.session.as_ref().is_some_and(BootSigner::online) {
            return wait;
        }
        self.session_retry
            .map_or(wait, |retry| wait.min(retry.saturating_duration_since(now)))
    }

    pub(crate) fn offline_signer(&self, boot_id: &str) -> BootSigner {
        BootSigner::offline(self, boot_id)
    }

    fn use_offline_key(&mut self) -> Result<(), Error> {
        if self.session.is_none() {
            let signer = self.offline_signer(&self.boot_id);
            let result = signer.save(&self.root, &self.config.stick_id);
            self.session = Some(signer);
            result.map_err(Error::SessionState)?;
        }
        Ok(())
    }

    fn lock_session(&self) -> Result<File, Error> {
        let folder = self.root.join(RUNTIME_DIR);
        fs::create_dir_all(&folder).map_err(Error::SessionState)?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(folder.join("upload.lock"))
            .map_err(Error::SessionState)?;
        // A held upload lock must not stall the reporting loop; the next retry takes it.
        file.try_lock()
            .map_err(|error| Error::SessionState(io::Error::other(error)))?;
        Ok(file)
    }

    pub(crate) fn lock_upload(&self) -> io::Result<Option<File>> {
        let folder = self.root.join(RUNTIME_DIR);
        match File::open(folder.join("upload.lock")) {
            Ok(file) => {
                file.lock_shared()?;
                Ok(Some(file))
            }
            // Images without the runtime directory can still use the legacy protocol.
            Err(error) if error.kind() == ErrorKind::NotFound && !folder.try_exists()? => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Confirms a few of the oldest boots over the network when too many are waiting, so that the
    /// rotation below can name the rest. Runs without the queue lock: the next snapshot, taken under
    /// it, leaves out every boot bound here.
    fn bind_overflow_boots(&mut self, queue: &Queue) -> Result<(), Error> {
        let mut boots = {
            let _lock = queue.lock()?;
            queue.offline_boots(self)?
        };
        for _ in 0..MAX_BOOT_PROBES {
            if boots.len() <= MAX_OFFLINE_BOOTS {
                break;
            }
            let index = self.boot_probe_cursor % boots.len();
            self.boot_probe_cursor = self.boot_probe_cursor.wrapping_add(1);
            let Some((id, (_, path))) = boots.iter().nth(index) else {
                break;
            };
            if self.confirm_boot_binding(path) {
                let id = id.clone();
                self.bound_boots.insert(id.clone());
                boots.remove(&id);
            }
        }
        Ok(())
    }

    fn rotate_with_history(
        &mut self,
        queue: Option<&Queue>,
        url: &str,
        now: Timestamp,
    ) -> Result<SessionReply, Error> {
        let boots = queue
            .map(|queue| queue.offline_boots(self))
            .transpose()?
            .unwrap_or_default();
        // An ingress receipt alone cannot guarantee that an old boot will survive rotation.
        if boots.len() > MAX_OFFLINE_BOOTS {
            return Err(Error::SessionBacklog);
        }
        if let Some(queue) = queue {
            queue.sign_before_rotation(self)?;
        }
        self.request_session(url, now, boots.into_keys().collect())
    }

    fn confirm_boot_binding(&self, path: &Path) -> bool {
        let Some(event) = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ck_protocol::Event>(&bytes).ok())
        else {
            return false;
        };
        let Some(url) = self.events_url() else {
            return false;
        };
        let body = event.canonical_bytes();
        let auth = self
            .offline_signer(&event.boot_id)
            .sign(EVENT_SIGNATURE_DOMAIN, &body);
        let Ok((status, answer)) = self.post_response(&url, &body, auth.headers(Builder::new()))
        else {
            return false;
        };
        match status {
            ureq::http::StatusCode::OK => serde_json::from_slice::<serde_json::Value>(&answer)
                .is_ok_and(|reply| reply["accepted"].as_u64() == Some(event.seq)),
            _ => duplicate_event(status, &answer, event.seq),
        }
    }

    fn request_session(
        &self,
        url: &str,
        now: Timestamp,
        offline_boots: Vec<String>,
    ) -> Result<SessionReply, Error> {
        let body = serde_json::to_vec(&SessionRequest {
            stick_id: self.config.stick_id.clone(),
            boot_id: self.boot_id.clone(),
            secret_id: self.session_secret_id.clone(),
            fingerprint_sha256: boot::fingerprint(&self.root),
            protection: boot::protection(&self.root),
            sent_at: now,
            offline_boots,
        })
        .expect("a session request serializes");
        let signature = ck_crypto::sign_tagged(
            SESSION_SIGNATURE_DOMAIN,
            self.config.token.expose().as_bytes(),
            &body,
        );
        let answer = accepted_body(self.post_response(
            url,
            &body,
            Builder::new().header(SIGNATURE_HEADER, signature),
        )?)?;
        let reply =
            serde_json::from_slice::<SessionReply>(&answer).map_err(|_| Error::SessionReply)?;
        // A bad or replayed reply must never replace a usable boot credential.
        if !reply.is_valid()
            || reply.next_secret_id == self.session_secret_id
            || reply.next_secret == self.config.token
        {
            return Err(Error::SessionReply);
        }
        Ok(reply)
    }

    fn install_session(&mut self, reply: SessionReply) -> Result<(), Error> {
        let key = ck_crypto::boot_key(
            &self.config.token,
            &reply.boot_nonce,
            &self.config.stick_id,
            &self.boot_id,
        )
        .ok_or(Error::SessionReply)?;
        let signer = BootSigner {
            secret_id: self.session_secret_id.clone(),
            next_secret_id: Some(reply.next_secret_id.clone()),
            config_sha256: self.settings_sha256.clone(),
            boot_id: self.boot_id.clone(),
            key: *key.expose(),
        };
        // If stopped on either side of the credential rename, load can select the right signer.
        signer
            .save(&self.root, &self.config.stick_id)
            .map_err(Error::SessionState)?;
        let path = boot_secret_path(&Root::new(&self.root), &self.settings_sha256);
        let next = format!("{}\n{}", reply.next_secret_id, reply.next_secret.expose());
        write_private(&path, next.as_bytes()).map_err(Error::SessionState)?;
        self.session = Some(signer);
        self.config.token = reply.next_secret;
        self.session_secret_id = reply.next_secret_id;
        Ok(())
    }
}

fn stage_private(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let parent = path.parent().expect("a private file has a state directory");
    fs::create_dir_all(parent)?;
    // Rotation holds the upload lock. Retrying consumes any staging file left after a kill.
    let temporary = path.with_extension("pending");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(temporary)
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::rename(stage_private(path, bytes)?, path)?;
    #[cfg(unix)]
    File::open(path.parent().ok_or(ErrorKind::NotFound)?)?.sync_all()?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::thread;

    use super::*;

    #[test]
    fn only_a_command_tagged_with_the_boot_key_can_run_in_a_session() {
        let stick = StickId::parse("test-stick").expect("stick ID");
        let token = ck_crypto::generate_stick_token();
        let boot_id = "boot-one";
        let key = ck_crypto::offline_boot_key(&token, &stick, boot_id);
        let session = BootSigner {
            boot_id: boot_id.to_owned(),
            secret_id: ENROL_SECRET_ID.to_owned(),
            next_secret_id: None,
            config_sha256: ck_crypto::sha256_hex(b"test settings"),
            key: *key.expose(),
        };
        let command = ck_protocol::Command {
            id: "command-1".to_owned(),
            stick_id: stick,
            issued_at: "2026-12-09T10:00:00Z".parse().expect("issued"),
            expires_at: "2026-12-09T10:01:00Z".parse().expect("expiry"),
            action: ck_protocol::Action::LockScreen,
        };
        let legacy = ck_crypto::sign_command(&token, command.clone());
        assert_eq!(session.verify_command(&legacy), Err(Refusal::BadSignature));
        let boot_command = ck_crypto::sign_command_with_boot_key(&key, command);
        assert!(session.verify_command(&boot_command).is_ok());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Exercise both sides of the same credential transaction.
    fn killed_between_write_and_rename_keeps_the_credential_and_ignores_the_candidate() {
        const CHILD_ROOT: &str = "CK_TEST_SESSION_ATOMIC_ROOT";
        const CONFIG: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let stick = StickId::parse("test-stick").expect("stick ID");
        let boot_id = "boot-one";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let root = PathBuf::from(root);
            let path = boot_secret_path(&Root::new(&root), CONFIG);
            let next = ck_crypto::generate_stick_token();
            let bytes = format!("next\n{}", next.expose());
            let _temporary = stage_private(&path, bytes.as_bytes()).expect("write and sync");
            fs::write(root.join("staged"), b"ready").expect("signal parent");
            loop {
                thread::park();
            }
        }

        let dir = tempfile::tempdir().expect("machine");
        let root = dir.path();
        let credential = boot_secret_path(&Root::new(root), CONFIG);
        let starting = ck_crypto::generate_stick_token();
        let nonce = ck_crypto::generate_boot_nonce();
        write_private(&credential, starting.expose().as_bytes()).expect("starting credential");
        let offline = BootSigner {
            boot_id: boot_id.to_owned(),
            secret_id: ENROL_SECRET_ID.to_owned(),
            next_secret_id: None,
            config_sha256: CONFIG.to_owned(),
            key: *ck_crypto::offline_boot_key(&starting, &stick, boot_id).expose(),
        };
        offline.save(root, &stick).expect("offline signer");
        let candidate = BootSigner {
            next_secret_id: Some("next".to_owned()),
            key: *ck_crypto::boot_key(&starting, &nonce, &stick, boot_id)
                .expect("key")
                .expose(),
            ..offline
        };
        candidate.save(root, &stick).expect("candidate prepared");
        let mut writer = Command::new(std::env::current_exe().expect("test program"))
            .args(["--exact", "session::tests::killed_between_write_and_rename_keeps_the_credential_and_ignores_the_candidate"])
            .env(CHILD_ROOT, root)
            .stdout(Stdio::null())
            .spawn()
            .expect("credential writer");
        let limit = Instant::now() + Duration::from_secs(10);
        let marker = root.join("staged");
        while !marker.exists() && Instant::now() < limit {
            thread::sleep(Duration::from_millis(10));
        }
        writer.kill().expect("kill the writer");
        assert!(!writer.wait().expect("reap writer").success());
        assert!(
            marker.exists(),
            "writer must reach the point just before rename"
        );

        assert_eq!(
            read_boot_secret(&credential).expect("last committed credential"),
            (ENROL_SECRET_ID.to_owned(), starting.clone())
        );
        let reopened =
            BootSigner::load(root, &stick, boot_id).expect("restart after pre-rename kill");
        assert!(!reopened.online());
        let next = ck_crypto::generate_stick_token();
        let bytes = format!("next\n{}", next.expose());
        let state = credential.parent().expect("state directory");
        let entries = || {
            fs::read_dir(state)
                .expect("credential files")
                .map(|entry| entry.expect("credential file").path())
        };
        assert!(
            entries().any(|file| file != credential),
            "a kill leaves the staged file"
        );
        let contains = |file: &Path, value: &str| {
            fs::read(file)
                .expect("state")
                .windows(value.len())
                .any(|part| part == value.as_bytes())
        };
        for file in entries() {
            assert!(!contains(&file, &nonce));
            if file != credential {
                assert!(!contains(&file, starting.expose()));
            }
        }

        write_private(&credential, bytes.as_bytes()).expect("same-boot retry committed");
        assert!(!credential.with_extension("pending").exists());
        assert_eq!(
            read_boot_secret(&credential).expect("next credential"),
            ("next".to_owned(), next)
        );
        let reopened =
            BootSigner::load(root, &stick, boot_id).expect("restart after committed rename");
        assert!(reopened.online());
        assert_eq!(
            reopened.sign(b"", b"check").signature,
            candidate.sign(b"", b"check").signature
        );
        for file in entries().chain([
            runtime_file(root, &stick, true),
            runtime_file(root, &stick, false),
        ]) {
            assert_eq!(
                fs::metadata(&file).expect("mode").permissions().mode() & 0o777,
                0o600
            );
            assert!(!contains(&file, starting.expose()));
            assert!(!contains(&file, &nonce));
        }
    }

    #[test]
    fn a_kill_after_staging_the_next_secret_is_cleared_and_the_old_secret_stays() {
        const CONFIG: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let stick = StickId::parse("test-stick").expect("stick ID");
        let dir = tempfile::tempdir().expect("machine");
        let root = dir.path();
        let credential = boot_secret_path(&Root::new(root), CONFIG);
        let old = ck_crypto::generate_stick_token();
        write_private(&credential, format!("old\n{}", old.expose()).as_bytes()).expect("live");
        let next = ck_crypto::generate_stick_token();
        let staged = stage_private(&credential, format!("next\n{}", next.expose()).as_bytes())
            .expect("stage");
        // The upload service holds the lock: the staged file is not touched.
        let lock_path = root.join(RUNTIME_DIR);
        fs::create_dir_all(&lock_path).expect("runtime dir");
        let held = File::create(lock_path.join("upload.lock")).expect("lock file");
        held.lock().expect("lock");
        clear_stale_staging(root, &stick, CONFIG);
        assert!(staged.exists(), "skipped while the lock is held");
        drop(held);
        clear_stale_staging(root, &stick, CONFIG);
        assert!(!staged.exists());
        // The old id is what the next session request carries, which the Hub answers again.
        let (id, _) = read_boot_secret(&credential).expect("old secret");
        assert_eq!(id, "old");
    }
}
