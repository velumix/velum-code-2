//! Pairing and revocable device credentials. Only credential hashes reach disk.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PAIR_SECONDS: u64 = 120;
const DEVICE_SECONDS: u64 = 90 * 24 * 60 * 60;
/// LAN companion uses unencrypted HTTP, so paired LAN devices are restricted
/// to view-only access with a short 8-hour lifetime.
pub const LAN_DEVICE_SECONDS: u64 = 8 * 60 * 60;

/// Constant-time equality for equal-length ASCII/hex secrets and digests.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
pub fn hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_at: u64,
    pub expires_at: u64,
    pub control: bool,
    #[serde(default)]
    pub usb: bool,
    #[serde(default)]
    pub lan: bool,
    #[serde(default)]
    pub tunnel: bool,
    #[serde(default)]
    pub tailscale: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub credential_hash: String,
}
impl Device {
    /// LAN devices are always capped to `LAN_DEVICE_SECONDS` from creation,
    /// including any legacy records persisted before the cap existed.
    pub fn effective_expires_at(&self) -> u64 {
        if self.lan {
            self.expires_at
                .min(self.created_at.saturating_add(LAN_DEVICE_SECONDS))
        } else {
            self.expires_at
        }
    }

    /// LAN devices never receive write/control permissions over unencrypted HTTP.
    pub fn effective_control(&self) -> bool {
        self.control && !self.lan
    }

    pub fn public(&self) -> Self {
        Self {
            control: self.effective_control(),
            expires_at: self.effective_expires_at(),
            credential_hash: String::new(),
            ..self.clone()
        }
    }
}

pub struct Pairing {
    pub usb: bool,
    pub lan: bool,
    pub tunnel: bool,
    pub tailscale: bool,
    pub invitation_hash: String,
    pub expires_at: u64,
    pub code: String,
    pub claim_hash: Option<String>,
    pub name: Option<String>,
    pub device: Option<Device>,
    pub credential: String,
}

#[derive(Serialize, Clone)]
pub struct Pending {
    pub name: String,
    pub code: String,
    pub expires_at: u64,
    #[serde(default)]
    pub lan: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Saved {
    pub enabled: bool,
    #[serde(default)]
    pub lan_enabled: bool,
    #[serde(default)]
    pub tunnel_enabled: bool,
    pub devices: Vec<Device>,
}

#[derive(Default)]
pub struct Auth {
    pub saved: Saved,
    pub pairing: Option<Pairing>,
    attempts: u32,
    attempts_since: u64,
}

impl Auth {
    pub fn new(saved: Saved) -> Self {
        Self {
            saved,
            ..Self::default()
        }
    }
    pub fn invite(&mut self, time: u64) -> (String, String) {
        let invitation = secret();
        let code = format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000);
        self.pairing = Some(Pairing {
            usb: false,
            lan: false,
            tunnel: false,
            tailscale: false,
            invitation_hash: hash(&invitation),
            expires_at: time + PAIR_SECONDS,
            code: code.clone(),
            claim_hash: None,
            name: None,
            device: None,
            credential: secret(),
        });
        (invitation, code)
    }

    /// Record which transport the current invitation was created for.
    pub fn mark_pairing(&mut self, usb: bool, lan: bool, tunnel: bool) {
        let Some(pairing) = self.pairing.as_mut() else {
            return;
        };
        pairing.usb |= usb;
        pairing.lan |= lan;
        pairing.tunnel |= tunnel;
    }

    /// Record Tailscale eligibility (used for dual USB + Tailscale auto-handoff pairings).
    pub fn mark_pairing_tailscale(&mut self, tailscale: bool) {
        let Some(pairing) = self.pairing.as_mut() else {
            return;
        };
        pairing.tailscale |= tailscale;
    }

    pub fn claim(
        &mut self,
        invitation: &str,
        claim: &str,
        name: &str,
        time: u64,
    ) -> Result<Pending, &'static str> {
        if time.saturating_sub(self.attempts_since) >= 60 {
            self.attempts = 0;
            self.attempts_since = time;
        }
        self.attempts += 1;
        if self.attempts > 20 {
            return Err("Too many pairing attempts. Wait a minute and try again.");
        }
        if claim.len() != 64 || !claim.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid pairing request.");
        }
        let pair = self
            .pairing
            .as_mut()
            .ok_or("Generate a new QR code on your desktop.")?;
        let invitation_digest = hash(invitation);
        if pair.expires_at <= time
            || !constant_time_eq(
                pair.invitation_hash.as_bytes(),
                invitation_digest.as_bytes(),
            )
        {
            return Err("This QR code has expired. Generate a new one.");
        }
        let claim_hash = hash(claim);
        if pair
            .claim_hash
            .as_ref()
            .is_some_and(|value| !constant_time_eq(value.as_bytes(), claim_hash.as_bytes()))
        {
            return Err("This QR code has already been scanned. Generate a new one.");
        }
        let name = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect::<String>();
        if name.is_empty() {
            return Err("Give this phone a name.");
        }
        if pair.claim_hash.is_none() {
            pair.claim_hash = Some(claim_hash);
            pair.name = Some(name);
        }
        Ok(Pending {
            name: pair.name.clone().unwrap_or_default(),
            code: pair.code.clone(),
            expires_at: pair.expires_at,
            lan: pair.lan,
        })
    }

    pub fn pending(&self, time: u64) -> Option<Pending> {
        self.pairing
            .as_ref()
            .filter(|p| p.expires_at > time && p.device.is_none())
            .and_then(|p| {
                p.name.as_ref().map(|name| Pending {
                    name: name.clone(),
                    code: p.code.clone(),
                    expires_at: p.expires_at,
                    lan: p.lan,
                })
            })
    }

    pub fn approve(&mut self, code: &str, control: bool, time: u64) -> Result<(), &'static str> {
        self.saved
            .devices
            .retain(|d| d.effective_expires_at() > time);
        if self.saved.devices.len() >= 10 {
            return Err("Remove a connected device before pairing another.");
        }
        let pair = self.pairing.as_mut().ok_or("Pairing expired.")?;
        if pair.expires_at <= time
            || !constant_time_eq(pair.code.as_bytes(), code.as_bytes())
            || pair.claim_hash.is_none()
        {
            return Err("Pairing expired or the code changed. Scan again.");
        }
        if pair.lan && control {
            return Err(
                "Local Wi-Fi (LAN) devices are limited to view-only access because LAN uses unencrypted HTTP. Approve as View-Only, or use Tailscale, Cloudflare Tunnel, or USB for full control.",
            );
        }
        if pair.device.is_some() {
            return Ok(());
        }
        let lifetime = if pair.lan {
            LAN_DEVICE_SECONDS
        } else {
            DEVICE_SECONDS
        };
        let device = Device {
            id: uuid::Uuid::new_v4().to_string(),
            name: pair.name.clone().unwrap_or_default(),
            created_at: time,
            expires_at: time + lifetime,
            control: control && !pair.lan,
            usb: pair.usb,
            lan: pair.lan,
            tunnel: pair.tunnel,
            tailscale: pair.tailscale || (!pair.usb && !pair.lan && !pair.tunnel),
            credential_hash: hash(&pair.credential),
        };
        self.saved.devices.push(device.clone());
        pair.device = Some(device);
        Ok(())
    }

    pub fn finish(
        &mut self,
        claim: &str,
        time: u64,
    ) -> Result<Option<(Device, String)>, &'static str> {
        let pair = self
            .pairing
            .as_ref()
            .ok_or("Pairing was cancelled. Scan a new code.")?;
        let claim_digest = hash(claim);
        let claim_matches = pair
            .claim_hash
            .as_deref()
            .is_some_and(|stored| constant_time_eq(stored.as_bytes(), claim_digest.as_bytes()));
        if pair.expires_at <= time || !claim_matches {
            return Err("Pairing expired. Scan a new code.");
        }
        let approved = pair
            .device
            .as_ref()
            .filter(|device| self.saved.devices.iter().any(|d| d.id == device.id))
            .is_some();
        if !approved {
            return Ok(None);
        }
        // One-shot credential delivery: immediately clear the in-memory
        // pairing slot so the plaintext session cookie cannot be replayed.
        let completed = self.pairing.take().expect("pairing verified above");
        let device = completed.device.expect("device verified above");
        Ok(Some((device, completed.credential)))
    }

    pub fn authenticate(&self, credential: &str, time: u64) -> Option<Device> {
        if credential.len() != 64 {
            return None;
        }
        let digest = hash(credential);
        let mut matched: Option<Device> = None;
        // Scan all saved devices with constant-time digest comparison so neither
        // prefix match length nor list position leaks via timing.
        for device in &self.saved.devices {
            let eq = constant_time_eq(device.credential_hash.as_bytes(), digest.as_bytes());
            if eq && device.effective_expires_at() > time && matched.is_none() {
                let mut effective = device.clone();
                effective.control = device.effective_control();
                effective.expires_at = device.effective_expires_at();
                matched = Some(effective);
            }
        }
        matched
    }
}
