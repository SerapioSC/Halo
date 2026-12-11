//! Notifications on the phone, even with the app closed (Web Push).
//!
//! The phone's browser gives Aureola an address at its push service (Google's for Chrome) and a key;
//! Aureola encrypts each notice for that key (RFC 8291, so the push service can't read it), signs a
//! short ticket with a key of its own (VAPID, RFC 8292), and posts it there. Only the phone that
//! subscribed can open it.
//!
//! What is told: the answer to a message sent from the phone, Aureola asking permission or a question
//! during such a run, and a run that failed. Never while the app is open on the phone.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
use aureola_core::Paths;
use aureola_protocol::events::{Event, RunOutcome};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;

use super::{Net, Phone};

/// How long the push service keeps a notice for a phone that is off.
const KEEP_FOR: Duration = Duration::from_secs(6 * 60 * 60);
/// The longest notice text.
const BODY_CHARS: usize = 180;

/// Where a phone gets its notices, as its browser gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub endpoint: String,
    pub keys: Keys,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    pub p256dh: String,
    pub auth: String,
}

impl Subscription {
    /// Only a push service's own address (https, not this PC or the network around it).
    pub fn valid(&self) -> bool {
        let Ok(url) = reqwest::Url::parse(&self.endpoint) else { return false };
        let host = url.host_str().unwrap_or_default();
        url.scheme() == "https"
            && host.contains('.')
            && !host.ends_with(".ts.net")
            && host.parse::<std::net::IpAddr>().is_err()
            && decode(&self.keys.p256dh).is_some_and(|k| k.len() == 65)
            && decode(&self.keys.auth).is_some_and(|k| k.len() == 16)
    }
}

/// Aureola's own signing key, made once and kept next to the phones.
pub struct Vapid {
    key: SigningKey,
}

impl Vapid {
    pub fn load_or_create(data_dir: &Path) -> Option<Self> {
        let file = data_dir.join("push-key.txt");
        if let Ok(text) = std::fs::read_to_string(&file)
            && let Some(bytes) = hex(text.trim())
            && let Ok(key) = SigningKey::from_slice(&bytes)
        {
            return Some(Self { key });
        }
        let key = (0..8).find_map(|_| SigningKey::from_slice(&random::<32>()?).ok())?;
        let text: String = key.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
        if let Err(e) = aureola_core::fs::atomic_write(&file, text.as_bytes()) {
            tracing::warn!("phone: could not save the notices key: {e}");
        }
        Some(Self { key })
    }

    /// The public half, as the phone's browser wants it.
    pub fn public(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.key.verifying_key().to_encoded_point(false).as_bytes())
    }

    /// The signed ticket for one push service (`aud`), good for 12 hours.
    fn ticket(&self, endpoint: &str, contact: &str) -> Option<String> {
        let url = reqwest::Url::parse(endpoint).ok()?;
        let audience = format!("{}://{}", url.scheme(), url.host_str()?);
        let expires = super::now_ms() / 1000 + 12 * 60 * 60;
        let head = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = URL_SAFE_NO_PAD.encode(json!({ "aud": audience, "exp": expires, "sub": contact }).to_string());
        let signed = format!("{head}.{claims}");
        let signature: Signature = self.key.sign(signed.as_bytes());
        Some(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes())))
    }
}

fn decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim().trim_end_matches('=').replace('+', "-").replace('/', "_");
    URL_SAFE_NO_PAD.decode(text).ok()
}

fn hex(text: &str) -> Option<Vec<u8>> {
    (text.len() % 2 == 0)
        .then(|| (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect())
        .flatten()
}

fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes)
}

/// The notice, encrypted for the phone (RFC 8291, "aes128gcm"), with a new key and salt each time.
fn encrypt(subscription: &Subscription, plain: &[u8]) -> Option<Vec<u8>> {
    let ours = (0..8).find_map(|_| SecretKey::from_slice(&random::<32>()?).ok())?;
    encrypt_with(subscription, plain, &ours, random::<16>()?)
}

fn encrypt_with(subscription: &Subscription, plain: &[u8], ours: &SecretKey, salt: [u8; 16]) -> Option<Vec<u8>> {
    let theirs_raw = decode(&subscription.keys.p256dh)?;
    let auth = decode(&subscription.keys.auth)?;
    let theirs = PublicKey::from_sec1_bytes(&theirs_raw).ok()?;
    let ours_raw = ours.public_key().to_encoded_point(false);
    let shared = p256::ecdh::diffie_hellman(ours.to_nonzero_scalar(), theirs.as_affine());

    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&theirs_raw);
    info.extend_from_slice(ours_raw.as_bytes());
    let mut ikm = [0_u8; 32];
    Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes()).expand(&info, &mut ikm).ok()?;

    let content = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    let mut key = [0_u8; 16];
    let mut nonce = [0_u8; 12];
    content.expand(b"Content-Encoding: aes128gcm\0", &mut key).ok()?;
    content.expand(b"Content-Encoding: nonce\0", &mut nonce).ok()?;

    let mut record = plain.to_vec();
    record.push(2); // the last (and only) record
    let sealed = Aes128Gcm::new_from_slice(&key).ok()?.encrypt(Nonce::from_slice(&nonce), record.as_slice()).ok()?;

    let mut body = salt.to_vec();
    body.extend_from_slice(&4096_u32.to_be_bytes());
    body.push(ours_raw.as_bytes().len() as u8);
    body.extend_from_slice(ours_raw.as_bytes());
    body.extend_from_slice(&sealed);
    Some(body)
}

/// One notice.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notice {
    pub title: String,
    pub body: String,
    /// A newer notice with the same tag takes the older one's place.
    pub tag: String,
    /// What opens when it is tapped.
    pub url: String,
    /// Stays until it is seen (Aureola is waiting for you).
    pub sticky: bool,
}

/// What happened in runs sent from the phone, turned into notices.
#[derive(Default)]
struct Watch {
    /// Run -> (conversation, the answer so far).
    runs: HashMap<String, (String, String)>,
    /// Runs Aureola started by itself (a reminder, the morning brief, a notice): their end is told to
    /// every phone, titled by who started it.
    reminders: std::collections::HashSet<String>,
    titles: HashMap<String, String>,
}

impl Watch {
    /// `phone_run` says whether a run was sent from the phone.
    fn see(&mut self, event: &Event, phone_run: impl Fn(&str) -> bool) -> Option<Notice> {
        let open = |session: &str| format!("/?s={session}");
        match event {
            Event::RunStarted { run_id, session_id, client, .. } => {
                self.runs.insert(run_id.clone(), (session_id.clone(), String::new()));
                if client.as_deref().is_some_and(aureola_agent::is_notice) {
                    self.reminders.insert(run_id.clone());
                    self.titles.insert(run_id.clone(), client.clone().unwrap_or_default());
                }
                None
            }
            Event::TextDelta { run_id, text } => {
                if let Some((_, answer)) = self.runs.get_mut(run_id)
                    && answer.len() < 2000
                {
                    answer.push_str(text);
                }
                None
            }
            Event::ApprovalRequested { run_id, approval_id, summary, .. } if phone_run(run_id) => {
                let session = self.runs.get(run_id).map(|(s, _)| s.as_str()).unwrap_or_default();
                Some(Notice {
                    title: "Auréola pede sua permissão".into(),
                    body: short(summary),
                    tag: format!("ask-{approval_id}"),
                    url: open(session),
                    sticky: true,
                })
            }
            Event::QuestionAsked { run_id, question_id, question, .. } if phone_run(run_id) => {
                let session = self.runs.get(run_id).map(|(s, _)| s.as_str()).unwrap_or_default();
                Some(Notice {
                    title: "Aureola te perguntou".into(),
                    body: short(question),
                    tag: format!("ask-{question_id}"),
                    url: open(session),
                    sticky: true,
                })
            }
            Event::RunFinished { run_id, session_id, outcome, message, .. } => {
                let (_, answer) = self.runs.remove(run_id).unwrap_or_default();
                if self.reminders.remove(run_id) {
                    let title = self.titles.remove(run_id).unwrap_or_else(|| "Aureola".into());
                    return (*outcome == RunOutcome::Done).then(|| Notice {
                        title,
                        body: if answer.trim().is_empty() { "Toque para ver.".into() } else { short(&answer) },
                        tag: format!("lembrete-{run_id}"),
                        url: open(session_id),
                        sticky: false,
                    });
                }
                if !phone_run(run_id) {
                    return None;
                }
                let (title, body) = match outcome {
                    RunOutcome::Done => {
                        ("Aureola respondeu", if answer.trim().is_empty() { "Pronto.".into() } else { short(&answer) })
                    }
                    RunOutcome::Cancelled => return None,
                    RunOutcome::Limit | RunOutcome::Failed => {
                        ("Auréola não terminou", short(message.as_deref().unwrap_or("Algo deu errado.")))
                    }
                };
                Some(Notice {
                    title: title.into(),
                    body,
                    tag: format!("run-{session_id}"),
                    url: open(session_id),
                    sticky: false,
                })
            }
            _ => None,
        }
    }
}

/// One line of plain text, without the markdown marks.
fn short(text: &str) -> String {
    let plain: String = text.chars().filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '>')).collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= BODY_CHARS {
        return line;
    }
    let cut: String = line.chars().take(BODY_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Follows the brain's events and tells the phones what they should know, for as long as Aureola runs.
pub async fn watch(phone: Phone) {
    let http = match reqwest::Client::builder().timeout(Duration::from_secs(20)).build() {
        Ok(http) => http,
        Err(e) => return tracing::warn!("phone: no notices: {e}"),
    };
    loop {
        let client = match Paths::resolve() {
            Ok(paths) => aureola_client::Client::connect_discovered(&paths, "Celular (avisos)").await.ok(),
            Err(_) => None,
        };
        if let Some(client) = client
            && let Ok((_, mut events)) = client.subscribe().await
        {
            let mut watch = Watch::default();
            while let Some(envelope) = events.recv().await {
                let notice = watch.see(&envelope.event, |run| phone.phone_run(run, false));
                if let Event::RunFinished { run_id, .. } = &envelope.event {
                    phone.phone_run(run_id, true);
                }
                let Some(notice) = notice else { continue };
                if phone.app_open() {
                    continue;
                }
                send_all(&phone, &http, &notice).await;
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// One notice to every phone with notices on (Aureola's own news, like an upgrade).
pub(super) async fn tell(phone: &Phone, title: &str, body: &str) {
    let Ok(http) = reqwest::Client::builder().timeout(Duration::from_secs(20)).build() else { return };
    let notice =
        Notice { title: title.into(), body: body.into(), tag: "aureola-news".into(), url: "/".into(), sticky: false };
    send_all(phone, &http, &notice).await;
}

async fn send_all(phone: &Phone, http: &reqwest::Client, notice: &Notice) {
    let Some(vapid) = phone.vapid() else { return };
    let contact = match phone.net() {
        Net::Ready(url) => url.trim_end_matches('/').to_string(),
        _ => "https://tailscale.com".to_string(),
    };
    let Ok(plain) = serde_json::to_vec(notice) else { return };
    for (token, subscription) in phone.subscriptions() {
        match send(http, &vapid, &contact, &subscription, &plain, notice.sticky).await {
            Ok(()) => tracing::info!(tag = %notice.tag, "phone: notice sent"),
            Err(Gone) => {
                tracing::info!("phone: a phone stopped taking notices");
                phone.set_push(&token, None);
            }
        }
    }
}

/// The phone no longer takes notices at this address.
struct Gone;

async fn send(
    http: &reqwest::Client,
    vapid: &Vapid,
    contact: &str,
    subscription: &Subscription,
    plain: &[u8],
    urgent: bool,
) -> Result<(), Gone> {
    let (Some(body), Some(ticket)) = (encrypt(subscription, plain), vapid.ticket(&subscription.endpoint, contact))
    else {
        return Ok(());
    };
    let sent = http
        .post(&subscription.endpoint)
        .header("TTL", KEEP_FOR.as_secs().to_string())
        .header("Urgency", if urgent { "high" } else { "normal" })
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header("Authorization", format!("vapid t={ticket}, k={}", vapid.public()))
        .body(body)
        .send()
        .await;
    match sent {
        Ok(response) if matches!(response.status().as_u16(), 404 | 410) => Err(Gone),
        Ok(response) if !response.status().is_success() => {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            tracing::warn!(%status, "phone: the push service refused a notice: {}", short(&text));
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::warn!("phone: notice not sent: {}", e.without_url());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8291, appendix A.
    #[test]
    fn encrypts_like_the_standard_says() {
        let subscription = Subscription {
            endpoint: "https://push.example.net/push/JzLQ3raZJfFBR0aqvOMsLrt54w4rJUsV".into(),
            keys: Keys {
                p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"
                    .into(),
                auth: "BTBZMqHH6r4Tts7J_aSIgg".into(),
            },
        };
        let ours = SecretKey::from_slice(&decode("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw").unwrap()).unwrap();
        let salt: [u8; 16] = decode("DGv6ra1nlYgDCS1FRnbzlw").unwrap().try_into().unwrap();
        let body = encrypt_with(&subscription, b"When I grow up, I want to be a watermelon", &ours, salt).unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.encode(body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
        assert!(subscription.valid());
    }

    #[test]
    fn only_push_services_are_taken() {
        let good = Subscription {
            endpoint: "https://fcm.googleapis.com/fcm/send/abc".into(),
            keys: Keys {
                p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"
                    .into(),
                auth: "BTBZMqHH6r4Tts7J_aSIgg".into(),
            },
        };
        assert!(good.valid());
        for endpoint in [
            "http://fcm.googleapis.com/x",
            "https://127.0.0.1/x",
            "https://localhost/x",
            "https://midia.taildc34aa.ts.net/api/send",
        ] {
            assert!(!Subscription { endpoint: endpoint.into(), ..good.clone() }.valid(), "{endpoint}");
        }
    }

    #[test]
    fn the_ticket_is_signed_for_the_push_service() {
        let dir = tempfile::tempdir().unwrap();
        let vapid = Vapid::load_or_create(dir.path()).unwrap();
        let again = Vapid::load_or_create(dir.path()).unwrap();
        assert_eq!(vapid.public(), again.public(), "the key is kept");
        assert_eq!(decode(&vapid.public()).unwrap().len(), 65);

        let ticket = vapid.ticket("https://fcm.googleapis.com/fcm/send/abc", "https://pc.example.ts.net").unwrap();
        let parts: Vec<&str> = ticket.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: serde_json::Value = serde_json::from_slice(&decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        let signature = Signature::from_slice(&decode(parts[2]).unwrap()).unwrap();
        use p256::ecdsa::signature::Verifier;
        vapid.key.verifying_key().verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature).unwrap();
    }

    #[test]
    fn tells_only_about_runs_sent_from_the_phone() {
        let mut watch = Watch::default();
        let phone_run = |run: &str| run == "r1";
        let started = |run: &str| Event::RunStarted {
            run_id: run.into(),
            session_id: format!("s-{run}"),
            model: "m".into(),
            text: "oi".into(),
            client: None,
            files: Vec::new(),
        };
        let finished = |run: &str, outcome| Event::RunFinished {
            run_id: run.into(),
            session_id: format!("s-{run}"),
            outcome,
            message: None,
            steps: 1,
            usage: Default::default(),
            cost_usd: None,
            today_usd: 0.0,
        };
        assert_eq!(watch.see(&started("r1"), phone_run), None);
        assert_eq!(watch.see(&started("r2"), phone_run), None);
        watch.see(&Event::TextDelta { run_id: "r1".into(), text: "Lembro sim, **mano**!".into() }, phone_run);

        let ask = Event::QuestionAsked {
            run_id: "r1".into(),
            question_id: "q1".into(),
            call_id: "c".into(),
            question: "Qual música?".into(),
            options: vec![],
        };
        let notice = watch.see(&ask, phone_run).unwrap();
        assert_eq!(
            (notice.title.as_str(), notice.url.as_str(), notice.sticky),
            ("Aureola te perguntou", "/?s=s-r1", true)
        );

        let done = watch.see(&finished("r1", RunOutcome::Done), phone_run).unwrap();
        assert_eq!(done.body, "Lembro sim, mano!");
        assert_eq!(watch.see(&finished("r2", RunOutcome::Done), phone_run), None, "sent from the PC");
        assert!(watch.runs.is_empty());

        watch.see(&started("r1"), phone_run);
        assert_eq!(watch.see(&finished("r1", RunOutcome::Cancelled), phone_run), None, "you stopped it");
    }

    #[test]
    fn long_answers_are_cut() {
        let text = "palavra ".repeat(100);
        let cut = short(&text);
        assert!(cut.chars().count() <= BODY_CHARS && cut.ends_with('…'));
    }
}
