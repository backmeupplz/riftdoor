//! Every key in Riftdoor. DESIGN.md explains why each one exists.

use std::sync::Arc;

use ml_kem::{Decapsulate, DecapsulationKey, EncapsulationKey, KeyExport, MlKem768};
use ring::{aead, digest, hkdf, rand::SecureRandom};
use rustls::crypto::{ActiveKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup};
use rustls::{NamedGroup, PeerMisbehaved, ProtocolVersion};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::proto::hex;

pub type Key = [u8; 32];
const SALT: usize = 24;
const KEM_PK: usize = 1184;
const KEM_CT: usize = 1088;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    ring::rand::SystemRandom::new().fill(&mut b).expect("the system's random source works");
    b
}

pub fn sha256(parts: &[&[u8]]) -> Key {
    let mut c = digest::Context::new(&digest::SHA256);
    parts.iter().for_each(|p| c.update(p));
    c.finish().as_ref().try_into().expect("32 bytes")
}

/// HKDF-SHA256.
pub fn derive(key: &[u8], salt: &[u8], info: &[&[u8]]) -> Key {
    let mut out = [0; 32];
    hkdf::Salt::new(hkdf::HKDF_SHA256, salt)
        .extract(key)
        .expand(info, hkdf::HKDF_SHA256)
        .and_then(|okm| okm.fill(&mut out))
        .expect("32 bytes is a valid HKDF length");
    out
}

/// ChaCha20-Poly1305 under a key of its own per message, derived from a random 24-byte salt, so one long-lived key
/// can seal any number of messages.
pub fn seal(key: &Key, aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let salt = random::<SALT>();
    let mut body = plain.to_vec();
    message_key(key, &salt)
        .seal_in_place_append_tag(aead::Nonce::assume_unique_for_key([0; 12]), aead::Aad::from(aad), &mut body)
        .expect("messages are far below the cipher's limit");
    [&salt[..], &body].concat()
}

pub fn open(key: &Key, aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (salt, body) = sealed.split_at_checked(SALT)?;
    let mut body = body.to_vec();
    let n = message_key(key, salt).open_in_place(aead::Nonce::assume_unique_for_key([0; 12]), aead::Aad::from(aad), &mut body).ok()?.len();
    body.truncate(n);
    Some(body)
}

fn message_key(key: &Key, salt: &[u8]) -> aead::LessSafeKey {
    let k = derive(key, salt, &[b"riftdoor message"]);
    aead::LessSafeKey::new(aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &k).expect("32-byte key"))
}

/// What a password becomes: `auth` proves it to the server, `wrap` seals the vault, and leaves the device only
/// sealed to a passkey.
/// Knowing one says nothing about the other.
pub struct PasswordKeys {
    pub auth: Key,
    pub wrap: Key,
}

/// The server's host goes in, so whoever runs one server can't use what it's told to log in to another.
pub fn password_keys(host: &str, email: &str, password: &str) -> PasswordKeys {
    let params = argon2::Params::new(64 * 1024, 3, 1, Some(32)).expect("valid parameters");
    let salt = sha256(&[b"riftdoor v2\n", host.to_ascii_lowercase().as_bytes(), b"\n", normal_email(email).as_bytes()]);
    let mut master = [0; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &salt, &mut master)
        .expect("valid lengths");
    PasswordKeys { auth: derive(&master, b"", &[b"riftdoor auth"]), wrap: derive(&master, b"", &[b"riftdoor wrap"]) }
}

/// How many network keys back a device may have fallen and still catch up. More than that, and it signs in again.
const PAST: usize = 32;
const MARK: usize = 16;

/// What the password seals: the network key, and what it takes to change it.
pub struct Vault {
    /// Makes each device's change key and member key. No device keeps it, so one that is taken can't change the network
    /// key, read what the others are sent when it does change, or pass for one of them.
    root: Key,
    pub network: Key,
    /// Marks of the network keys before this one, oldest first.
    past: Vec<u8>,
}

impl Default for Vault {
    fn default() -> Self {
        Vault { root: random(), network: random(), past: Vec::new() }
    }
}

impl Vault {
    pub fn open(wrap: &Key, sealed: &[u8]) -> Option<Vault> {
        if let Some(network) = open(wrap, b"network", sealed) {
            // From version 0.1.0, which sealed the network key alone. The root key it gets here is new each time, and the
            // account keeps the one from its first change.
            return Some(Vault { network: network.try_into().ok()?, ..Vault::default() });
        }
        let v = open(wrap, b"vault", sealed)?;
        let (root, rest) = v.split_first_chunk()?;
        let (network, past) = rest.split_first_chunk()?;
        Some(Vault { root: *root, network: *network, past: past.into() })
    }

    pub fn seal(&self, wrap: &Key) -> Vec<u8> {
        seal(wrap, b"vault", &[&self.root[..], &self.network, &self.past].concat())
    }

    /// The same account with a new network key.
    pub fn next(&self) -> Vault {
        let past = [&self.past[..], &mark(&self.network)].concat();
        Vault { root: self.root, network: random(), past: past[past.len().saturating_sub(PAST * MARK)..].into() }
    }

    /// Whether a device with this network key can move on to ours.
    pub fn replaces(&self, network: &[u8]) -> bool {
        self.past.as_chunks().0.contains(&mark(network))
    }

    /// The key that a new network key reaches this one device under. It is bound to the device's own WireGuard key, since
    /// the server picks the ids and could give a removed device's to a new one.
    pub fn change_key(&self, id: u64, device: &[u8]) -> Key {
        derive(&self.root, b"", &[b"riftdoor change", &id.to_be_bytes(), device])
    }

    /// Shows, to someone with the password, that this device was given this very network key by someone with the password.
    /// A removed device never gets the one for the next, even from another device that did.
    pub fn member_key(&self, id: u64, device: &[u8]) -> Key {
        derive(&self.root, b"", &[b"riftdoor member", &mark(&self.network), &id.to_be_bytes(), device])
    }

    /// The network key for one device.
    pub fn seal_to(&self, id: u64, device: &[u8]) -> Vec<u8> {
        let plain = [&self.network[..], &self.member_key(id, device), &self.past].concat();
        seal(&self.change_key(id, device), b"new network key", &plain)
    }
}

/// What `Vault::seal_to` seals.
pub struct NewKey {
    pub network: Key,
    pub member: Key,
    past: Vec<u8>,
}

impl NewKey {
    pub fn open(change_key: &[u8], sealed: &[u8]) -> Option<NewKey> {
        let v = open(change_key.try_into().ok()?, b"new network key", sealed)?;
        let (network, rest) = v.split_first_chunk()?;
        let (member, past) = rest.split_first_chunk()?;
        Some(NewKey { network: *network, member: *member, past: past.into() })
    }

    /// Whether it came after this one. An older key sent again didn't, nor did one that was made on some other device
    /// without knowing of ours.
    pub fn replaces(&self, network: &[u8]) -> bool {
        self.past.as_chunks().0.contains(&mark(network))
    }
}

fn mark(network: &[u8]) -> [u8; MARK] {
    sha256(&[b"riftdoor network key", network])[..MARK].try_into().expect("16 bytes")
}

/// The same two keys from the secret a passkey gives the server's page, which no one can guess, so it needs no Argon2.
pub fn passkey_keys(secret: &Key) -> PasswordKeys {
    PasswordKeys { auth: derive(secret, b"", &[b"riftdoor passkey auth"]), wrap: derive(secret, b"", &[b"riftdoor passkey wrap"]) }
}

/// Opens the code the passkey page shows: X25519 with the key in the page's link, then AES-256-GCM, both of which
/// browsers have. The other half of the link's key stays in this process, so the link and the code together open nothing.
pub fn open_page_code(key: &StaticSecret, code: &str) -> Option<Key> {
    let code = hex::decode(code.trim())?;
    let (theirs, body) = code.split_first_chunk::<32>()?;
    let shared = key.diffie_hellman(&PublicKey::from(*theirs));
    let k = derive(shared.as_bytes(), &[&theirs[..], PublicKey::from(key).as_bytes()].concat(), &[b"riftdoor page"]);
    let k = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &k).ok()?);
    let mut body = body.to_vec();
    (&*k.open_in_place(aead::Nonce::assume_unique_for_key([0; 12]), aead::Aad::empty(), &mut body).ok()?).try_into().ok()
}

/// The code a server mails to confirm an address: made from the signup itself, so there is nothing to keep, and good
/// for that password and quarter of an hour only.
pub fn mail_code(server: &Key, email: &str, auth: &[u8], step: u64) -> String {
    hex::encode(&derive(server, b"", &[b"riftdoor mail", &step.to_be_bytes(), auth, email.as_bytes()])[..6])
}

pub const BASE32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
pub const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base32 for authenticator keys (whose 20 bytes need no padding), or padded base64 for mail servers.
pub fn base(alphabet: &[u8], b: &[u8]) -> String {
    let bits: Vec<u8> = b.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).collect();
    let digit = |c: &[u8]| alphabet[(0..alphabet.len().ilog2() as usize).fold(0, |n, i| n * 2 + *c.get(i).unwrap_or(&0) as usize)] as char;
    let mut out: String = bits.chunks(alphabet.len().ilog2() as usize).map(digit).collect();
    while alphabet.len() == 64 && !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

pub fn normal_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// One ML-KEM-768 exchange between two devices, used once and dropped.
pub struct Offer {
    key: DecapsulationKey<MlKem768>,
    pub public: Vec<u8>,
}

impl Default for Offer {
    fn default() -> Self {
        let key = DecapsulationKey::<MlKem768>::from_seed(random::<64>().into());
        let public = key.encapsulation_key().to_bytes().to_vec();
        Offer { key, public }
    }
}

impl Offer {
    /// The other end's answer gives the same preshared key it already has.
    pub fn finish(&self, network: &Key, ids: (u64, u64), ct: &[u8]) -> Option<Key> {
        let ss = self.key.decapsulate_slice(ct).ok()?;
        Some(psk(network, ids, &ss, &self.public, ct))
    }
}

/// Answers an offer: the ciphertext to send back, and the preshared key.
pub fn answer(network: &Key, ids: (u64, u64), offer: &[u8]) -> Option<(Vec<u8>, Key)> {
    let ek = EncapsulationKey::<MlKem768>::new(offer.try_into().ok()?).ok()?;
    let (ct, ss) = ek.encapsulate_deterministic(&random::<32>().into());
    Some((ct.to_vec(), psk(network, ids, &ss, offer, &ct)))
}

/// WireGuard's preshared key for a pair of devices. It needs both the network key (so the server can't sit in the
/// middle) and this exchange's secret (so a network key stolen later doesn't open recorded traffic).
fn psk(network: &Key, (offerer, answerer): (u64, u64), ss: &[u8], offer: &[u8], ct: &[u8]) -> Key {
    let ikm = [&derive(network, b"", &[b"riftdoor psk"])[..], ss].concat();
    derive(&ikm, &sha256(&[offer, ct]), &[b"riftdoor pair", &offerer.to_be_bytes(), &answerer.to_be_bytes()])
}

/// Seals what two devices tell each other outside WireGuard. The network key keeps the server out, and the devices' own
/// keys every other device, one that was removed included.
pub fn pair_key(network: &Key, ours: &StaticSecret, theirs: &PublicKey) -> Option<Key> {
    let shared = ours.diffie_hellman(theirs);
    let mut ends = [PublicKey::from(ours).to_bytes(), theirs.to_bytes()];
    ends.sort();
    let key = || derive(&[&network[..], shared.as_bytes()].concat(), b"", &[b"riftdoor pair messages", &ends[0], &ends[1]]);
    shared.was_contributory().then(key)
}

/// rustls that speaks X25519MLKEM768 and nothing else: a server without it is refused, not quietly downgraded to. Mail
/// servers rarely have it yet, so for them it is only preferred.
pub fn tls_config(only_hybrid: bool) -> Arc<rustls::ClientConfig> {
    const TLS13: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    #[allow(deprecated)] // deprecated for having no post-quantum key exchange, which is added here
    let mut provider: CryptoProvider = rustls::crypto::ring::default_provider();
    if only_hybrid {
        provider.kx_groups.clear();
    }
    provider.kx_groups.insert(0, &X25519MlKem768);
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(if only_hybrid { TLS13 } else { rustls::ALL_VERSIONS })
        .expect("ring has suites for both versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    if only_hybrid {
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
    }
    Arc::new(config)
}

#[derive(Debug)]
struct X25519MlKem768;

struct Active {
    kem: DecapsulationKey<MlKem768>,
    x: StaticSecret,
    share: Vec<u8>,
}

impl SupportedKxGroup for X25519MlKem768 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        let Offer { key: kem, public } = Offer::default();
        let x = StaticSecret::from(random::<32>());
        let share = [&public[..], PublicKey::from(&x).as_bytes()].concat();
        Ok(Box::new(Active { kem, x, share }))
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, v: ProtocolVersion) -> bool {
        v == ProtocolVersion::TLSv1_3
    }
}

impl ActiveKeyExchange for Active {
    /// The server's share is ML-KEM ciphertext ‖ X25519 key; the secret is ML-KEM's ‖ X25519's.
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, rustls::Error> {
        let bad = || rustls::Error::from(PeerMisbehaved::InvalidKeyShare);
        let (ct, x) = peer.split_at_checked(KEM_CT).ok_or_else(bad)?;
        let x: Key = x.try_into().map_err(|_| bad())?;
        let ss_m = self.kem.decapsulate_slice(ct).map_err(|_| bad())?;
        let ss_x = self.x.diffie_hellman(&PublicKey::from(x));
        if !ss_x.was_contributory() {
            return Err(bad());
        }
        Ok(SharedSecret::from(&[&ss_m[..], ss_x.as_bytes()].concat()[..]))
    }

    fn pub_key(&self) -> &[u8] {
        debug_assert_eq!(self.share.len(), KEM_PK + 32);
        &self.share
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

/// RFC 6238 with SHA-1, six digits and 30-second steps, which every authenticator app reads. Gives the matching step,
/// so the server can refuse a code it has already taken.
pub fn totp_step(secret: &[u8], code: &str, now: u64) -> Option<u64> {
    let step = now / 30;
    (step.saturating_sub(1)..=step + 1).find(|&s| totp(secret, s) == code.trim())
}

pub fn totp(secret: &[u8], step: u64) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let mac = ring::hmac::sign(&key, &step.to_be_bytes());
    let mac = mac.as_ref();
    let at = (mac[19] & 15) as usize;
    let n = u32::from_be_bytes(mac[at..at + 4].try_into().expect("4 bytes")) & 0x7fff_ffff;
    format!("{:06}", n % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_messages_open_only_as_sealed() {
        let k = random();
        let s = seal(&k, b"to:1", b"hello");
        assert_eq!(open(&k, b"to:1", &s).unwrap(), b"hello");
        assert!(open(&k, b"to:2", &s).is_none());
        assert!(open(&random(), b"to:1", &s).is_none());
        assert!(open(&k, b"to:1", &s[..s.len() - 1]).is_none());
        assert!(open(&k, b"to:1", b"short").is_none());
    }

    #[test]
    fn both_ends_get_the_same_key_and_nobody_else_does() {
        let (net, ids, offer) = (random(), (1, 2), Offer::default());
        let (ct, theirs) = answer(&net, ids, &offer.public).unwrap();
        assert_eq!(offer.finish(&net, ids, &ct).unwrap(), theirs);
        assert_ne!(offer.finish(&random(), ids, &ct).unwrap(), theirs, "a server without the network key");
        assert_ne!(offer.finish(&net, (2, 1), &ct).unwrap(), theirs);
        assert!(answer(&net, ids, &offer.public[1..]).is_none());
    }

    #[test]
    fn only_the_two_devices_share_their_pair_key() {
        let [a, b, c] = [(); 3].map(|()| StaticSecret::from(random::<32>()));
        let (net, public) = (random(), |k: &StaticSecret| PublicKey::from(k));
        let ab = pair_key(&net, &a, &public(&b));
        assert!(ab.is_some() && ab == pair_key(&net, &b, &public(&a)));
        assert!(ab != pair_key(&net, &c, &public(&a)) && ab != pair_key(&net, &c, &public(&b)), "another device of the network");
        assert_ne!(ab, pair_key(&random(), &a, &public(&b)));
        assert!(pair_key(&net, &a, &PublicKey::from([0; 32])).is_none());
    }

    #[test]
    fn password_keys_are_stable_and_separate() {
        let a = password_keys("One.example", " Me@Example.com", "correct horse");
        let b = password_keys("one.example", "me@example.com", "correct horse");
        assert_eq!((a.auth, a.wrap), (b.auth, b.wrap));
        assert_ne!(a.auth, a.wrap);
        assert_ne!(a.auth, password_keys("one.example", "you@example.com", "correct horse").auth);
        assert_ne!(a.auth, password_keys("two.example", "me@example.com", "correct horse").auth);
    }

    #[test]
    fn a_network_key_only_moves_forward() {
        let (wrap, first) = (random(), Vault::default());
        let second = first.next();
        let third = Vault::open(&wrap, &second.seal(&wrap)).unwrap().next();
        let key = first.change_key(1, b"device");
        assert_eq!(third.change_key(1, b"device"), key);
        let sent = |v: &Vault| NewKey::open(&key, &v.seal_to(1, b"device")).unwrap();
        assert_eq!((sent(&second).network, sent(&second).member), (second.network, second.member_key(1, b"device")));
        assert!(sent(&second).replaces(&first.network) && sent(&third).replaces(&first.network), "missing one is fine");
        assert!(!sent(&third).replaces(&third.network), "nothing new");
        assert!(!sent(&second).replaces(&third.network), "an old one again");
        assert!(!sent(&first.next().next()).replaces(&second.network), "made without knowing of ours");
        assert!(third.replaces(&first.network) && !second.replaces(&third.network));

        // Another device's change key opens nothing: not under the same id, nor with the same WireGuard key.
        let others = [first.change_key(2, b"device"), first.change_key(1, b"another"), Vault::default().change_key(1, b"device")];
        assert!(others.iter().all(|k| NewKey::open(k, &second.seal_to(1, b"device")).is_none()));
        assert!(NewKey::open(&[], &second.seal_to(1, b"device")).is_none(), "a device from 0.1.0 has none");
        assert_ne!(first.member_key(1, b"device"), second.member_key(1, b"device"));

        let late = (0..PAST).fold(first.next(), |v, _| v.next());
        assert!(!late.replaces(&first.network) && late.past.len() == PAST * MARK);
        assert!(Vault::open(&random(), &first.seal(&wrap)).is_none());
    }

    #[test]
    fn a_vault_from_0_1_0_opens() {
        let (wrap, network) = (random(), random::<32>());
        assert_eq!(Vault::open(&wrap, &seal(&wrap, b"network", &network)).unwrap().network, network);
    }

    #[test]
    fn page_codes_open_only_with_their_link() {
        // Made with WebCrypto, for the secret 32 × 09.
        let key = StaticSecret::from(std::array::from_fn(|i| i as u8));
        let code = "8a194e3635a8c52f86135257a4b800cb7c61be15829cce947469650f54b7e30ec69dc04ad072b667007bbf6dd9f23d52998d5ab0cdf20990724148923a31591e0f365a30a2740c884f22913a4a54e40b";
        assert_eq!(open_page_code(&key, &format!(" {code}\n")), Some([9; 32]));
        assert_eq!(open_page_code(&StaticSecret::from(random::<32>()), code), None);
        assert_eq!(open_page_code(&key, &code[2..]), None);
        assert_eq!(open_page_code(&key, "0707"), None);
        let k = passkey_keys(&[9; 32]);
        assert_ne!(k.auth, k.wrap);
    }

    #[test]
    fn mail_codes_are_for_one_signup() {
        let (server, code) = ([1; 32], mail_code(&[1; 32], "me@example.com", &[2; 32], 5));
        assert_eq!(code.len(), 12);
        assert_ne!(code, mail_code(&server, "you@example.com", &[2; 32], 5));
        assert_ne!(code, mail_code(&server, "me@example.com", &[3; 32], 5));
        assert_ne!(code, mail_code(&server, "me@example.com", &[2; 32], 6));
        assert_ne!(code, mail_code(&[4; 32], "me@example.com", &[2; 32], 5));
    }

    #[test]
    fn base32_and_base64() {
        assert_eq!(base(BASE32, b"12345678901234567890"), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(["f", "fo", "foo", "foob"].map(|s| base(BASE64, s.as_bytes())), ["Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }

    #[test]
    fn rfc_6238_vectors() {
        let secret = b"12345678901234567890";
        assert_eq!(totp(secret, 59 / 30), "287082");
        assert_eq!(totp(secret, 1111111109 / 30), "081804");
        assert_eq!(totp_step(secret, "287082", 89), Some(1), "the step before still counts");
        assert_eq!(totp_step(secret, "287082", 120), None);
    }

    /// What a server does with our TLS share.
    #[test]
    fn tls_hybrid_round_trip() {
        let kx = X25519MlKem768.start().unwrap();
        let ek = EncapsulationKey::<MlKem768>::new(kx.pub_key()[..KEM_PK].try_into().unwrap()).unwrap();
        let (ct, ss_m) = ek.encapsulate_deterministic(&random::<32>().into());
        let server = StaticSecret::from(random::<32>());
        let ss_x = server.diffie_hellman(&PublicKey::from(<Key>::try_from(&kx.pub_key()[KEM_PK..]).unwrap()));
        let ours = kx.complete(&[&ct[..], PublicKey::from(&server).as_bytes()].concat()).unwrap();
        assert_eq!(ours.secret_bytes(), [&ss_m[..], ss_x.as_bytes()].concat());
        assert!(X25519MlKem768.start().unwrap().complete(&ct).is_err());
    }
}
