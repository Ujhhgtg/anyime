mod wire;

use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use openssl::{
    bn::BigNumContext,
    derive::Deriver,
    ec::{EcGroup, EcKey, EcPoint, PointConversionForm},
    hash::{MessageDigest, hash},
    nid::Nid,
    pkey::{PKey, Private},
    symm::{Cipher, decrypt, encrypt},
};
use prost::Message;
use reqwest::{
    blocking::Client,
    header::{HeaderMap, HeaderName, HeaderValue},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wire::*;

const HOST: &str = "https://wetype.weixin.qq.com";
const VERSION: &str = "3.5.4.57423";
const OS_TYPE: &str = "1";
const SCENE: &str = "1";
const DEVICE: &str = "AnyIME";
const BOOTSTRAP_KEY: &[u8; 32] = b"G7E1C8B0D7D7E4L3J2U9D6W0B2M8Q6O5";
const SIGN_SALT: &str = "aI0wC6qT1nB3nN5r";
const MAX_RESPONSE: usize = 256 * 1024;

type CloudResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Deserialize, Serialize)]
struct Registration {
    device_code: String,
    uuid: String,
    uin: u64,
    server_key: String,
}

pub struct CloudClient {
    http: Client,
    registration_path: PathBuf,
    registration: Registration,
    secret: PKey<Private>,
    key: Option<String>,
    time_offset: i64,
    task: u32,
}

#[derive(Clone, Copy)]
enum Endpoint {
    Timestamp,
    Key,
    Register,
    Search,
}

impl Endpoint {
    fn path(self) -> &'static str {
        match self {
            Self::Timestamp => "/timestamp",
            Self::Key => "/oauth_pubkey_v2",
            Self::Register => "/gen_uin_v2",
            Self::Search => "/api_v2",
        }
    }
}

impl CloudClient {
    pub fn new(registration_path: PathBuf) -> CloudResult<Self> {
        let registration = match fs::read(&registration_path) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let uuid = Uuid::new_v4();
                let compact = uuid.simple().to_string();
                let prefix = format!("AND{DEVICE:0>17}{}", &compact[..12]);
                let checksum = md5(format!("{prefix}{SIGN_SALT}").as_bytes())?;
                Registration {
                    device_code: format!("{prefix}{checksum}"),
                    uuid: uuid.to_string(),
                    uin: 0,
                    server_key: String::new(),
                }
            }
            Err(error) => return Err(error.into()),
        };
        let group = EcGroup::from_curve_name(Nid::SECP128R1)?;
        Ok(Self {
            http: Client::builder()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_millis(1800))
                .timeout(Duration::from_secs(3))
                .build()?,
            registration_path,
            registration,
            secret: PKey::from_ec_key(EcKey::generate(&group)?)?,
            key: None,
            time_offset: 0,
            task: 0,
        })
    }

    fn save_registration(&self) -> CloudResult<()> {
        let path = &self.registration_path;
        fs::create_dir_all(
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new(".")),
        )?;
        let temp = path.with_extension("tmp");
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(&serde_json::to_vec(&self.registration)?)?;
        file.sync_all()?;
        fs::rename(temp, path)?;
        Ok(())
    }

    pub fn initialize(&mut self) -> CloudResult<()> {
        let started = now()?;
        let response = Timestamp::decode(
            self.request(Endpoint::Timestamp, 0, &[], None, "")?
                .as_slice(),
        )?;
        let server_ms = i64::try_from(response.milliseconds)?;
        if server_ms < 1_500_000_000_000 {
            return Err("invalid WeType server timestamp".into());
        }
        self.time_offset = server_ms - (started + now()?) / 2;
        let ec = self.secret.ec_key()?;
        let mut context = BigNumContext::new()?;
        let public_key = hex::encode_upper(ec.public_key().to_bytes(
            ec.group(),
            PointConversionForm::UNCOMPRESSED,
            &mut context,
        )?);
        let request = KeyRequest {
            public_key,
            previous_server_key: self.registration.server_key.clone(),
            need_uin: self.registration.uin == 0,
            device_code: self.registration.device_code.clone(),
            uin: self.registration.uin,
            device_info: format!("AnyIME;Linux;standalone;{DEVICE};sdk 34;PHONE"),
            device_name: DEVICE.to_owned(),
        };
        let response = KeyResponse::decode(
            self.request(
                Endpoint::Key,
                0x7fff_fffe,
                &request.encode_to_vec(),
                Some(BOOTSTRAP_KEY),
                "",
            )?
            .as_slice(),
        )?;
        if response.status != 0 {
            return Err(format!("WeType handshake status {}", response.status).into());
        }
        let public = hex::decode(&response.public_key)?;
        if public.len() != 33 || public[0] != 4 {
            return Err("invalid WeType peer key".into());
        }
        let point = EcPoint::from_bytes(ec.group(), &public, &mut context)?;
        let peer = EcKey::from_public_key(ec.group(), &point)?;
        peer.check_key()?;
        let peer = PKey::from_ec_key(peer)?;
        let mut deriver = Deriver::new(&self.secret)?;
        deriver.set_peer(&peer)?;
        let shared = deriver.derive_to_vec()?;
        if shared.len() != 16 {
            return Err("invalid WeType shared key length".into());
        }
        let key = hex::encode_upper(shared);
        if self.registration.uin == 0 {
            if response.registration_token.is_empty() {
                return Err("WeType omitted the registration token".into());
            }
            let request = UinRequest {
                device_code: self.registration.device_code.clone(),
                server_key: response.public_key.clone(),
                uuid: self.registration.uuid.clone(),
            };
            let registration = UinResponse::decode(
                self.request(
                    Endpoint::Register,
                    0x7fff_fffd,
                    &request.encode_to_vec(),
                    Some(key.as_bytes()),
                    &response.registration_token,
                )?
                .as_slice(),
            )?;
            if registration.status != 0 || registration.uin == 0 {
                return Err(format!("WeType registration status {}", registration.status).into());
            }
            self.registration.uin = registration.uin;
        }
        self.registration.server_key = response.public_key;
        self.save_registration()?;
        self.key = Some(key);
        Ok(())
    }

    pub fn search(&mut self, input: &str) -> CloudResult<Vec<(String, String)>> {
        if input.is_empty()
            || input.len() > 64
            || !input
                .bytes()
                .all(|key| key.is_ascii_lowercase() || key == b'\'')
        {
            return Ok(Vec::new());
        }
        let request = CandidateRequest {
            command: 2,
            request_id: format!("{}_1", &Uuid::new_v4().simple().to_string()[..16]),
            dictionary_version: 11520,
            body: CandidateRequestBody {
                keys: input.chars().map(|key| key.to_string()).collect(),
                limit: 10,
                mode: 0,
                metadata: CandidateRequestMetadata {
                    platform: 1,
                    keyboard: 1,
                    capabilities: 15,
                    input_mode: 0,
                    protocol_version: 1,
                    application: DEVICE.to_owned(),
                    version: VERSION.rsplit_once('.').unwrap().0.to_owned(),
                    field11: 0,
                    field12: 0,
                    scene: 2,
                    field14: String::new(),
                    field15: 1,
                },
            },
        };
        self.search_payload(&request.encode_to_vec())
    }

    pub fn search_payload(&mut self, payload: &[u8]) -> CloudResult<Vec<(String, String)>> {
        if self.key.is_none() {
            self.initialize()?;
        }
        self.task = self.task.wrapping_add(1).max(1);
        let response = self.request(
            Endpoint::Search,
            self.task,
            payload,
            self.key.as_deref().map(str::as_bytes),
            "",
        );
        if response.is_err() {
            self.key = None;
        }
        let response = response?;
        let search = SearchResponse::decode(response.as_slice())?;
        if let Some(status) = search.status.filter(|status| status.code != 0) {
            return Err(format!("WeType search status {}", status.code).into());
        }
        let result = search
            .result
            .ok_or("WeType response omitted the candidate result")?;
        if result.status != 0 {
            return Err(format!("WeType candidate status {}", result.status).into());
        }
        Ok(result
            .rows
            .into_iter()
            .filter_map(|row| row.candidate)
            .filter(|candidate| !candidate.text.is_empty())
            .map(|candidate| (candidate.text, candidate.syllable))
            .collect())
    }

    fn request(
        &self,
        endpoint: Endpoint,
        task: u32,
        plain: &[u8],
        key: Option<&[u8]>,
        token: &str,
    ) -> CloudResult<Vec<u8>> {
        let body = match key {
            Some(key) => encrypt(Cipher::aes_256_ecb(), key, None, plain)?,
            None => plain.to_vec(),
        };
        let timestamp = (now()? + self.time_offset).to_string();
        let checksum = md5(&body)?;
        let trace = Uuid::new_v4().simple().to_string();
        let trace = &trace[..16];
        let task = task.to_string();
        let uin = self.registration.uin.to_string();
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("kb-ostype", OS_TYPE),
            ("kb-version", VERSION),
            ("kb-systemversion", "34"),
            ("kb-packagetype", "2"),
            ("kb-timestamp", &timestamp),
            ("kb-bodymd5", &checksum),
            ("kb-traceid", trace),
            ("kb-taskid", &task),
            ("kb-scene", SCENE),
            ("kb-compressiontype", "1"),
            ("content-type", "application/octet-stream"),
            ("use_debugnet", "0"),
        ] {
            headers.insert(HeaderName::from_static(name), HeaderValue::from_str(value)?);
        }
        let mut signing = format!("{OS_TYPE}{VERSION}{SCENE}");
        match endpoint {
            Endpoint::Timestamp => {}
            Endpoint::Key => {
                headers.insert("kb-devicecoderestrictionv2", HeaderValue::from_static("1"));
                headers.insert("kb-uin", HeaderValue::from_str(&uin)?);
                signing.push_str(&format!("{timestamp}{checksum}{trace}{task}"));
            }
            Endpoint::Register => {
                headers.insert("kb-devicecoderestrictionv2", HeaderValue::from_static("1"));
                headers.insert("kb-genuintoken", HeaderValue::from_str(token)?);
                signing.push_str(&format!("{timestamp}{checksum}{token}{trace}{task}"));
            }
            Endpoint::Search => {
                let key = key.ok_or("WeType search requires a session key")?;
                headers.insert("kb-uin", HeaderValue::from_str(&uin)?);
                headers.insert("kb-cmdid", HeaderValue::from_static("4329"));
                headers.insert("kb-subcmdid", HeaderValue::from_static("2"));
                headers.insert(
                    "kb-sharedkeysuffix",
                    HeaderValue::from_bytes(&key[key.len() - 4..])?,
                );
                signing.push_str(&format!("43292{timestamp}{checksum}{uin}{trace}{task}"));
            }
        }
        if !matches!(endpoint, Endpoint::Timestamp) {
            signing.push_str(SIGN_SALT);
            headers.insert(
                "kb-sign",
                HeaderValue::from_str(&hex::encode_upper(openssl::sha::sha256(
                    signing.as_bytes(),
                )))?,
            );
        }
        let response = self
            .http
            .post(format!("{HOST}{}", endpoint.path()))
            .headers(headers)
            .body(body)
            .send()?;
        let status = response.status();
        if !status.is_success() {
            let code = response
                .headers()
                .get("kb-errcode")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<i32>().ok());
            return Err(format!(
                "WeType {} returned HTTP {status} ({code:?})",
                endpoint.path()
            )
            .into());
        }
        let compression = response
            .headers()
            .get("kb-compressiontype")
            .map(HeaderValue::to_str)
            .transpose()?
            .unwrap_or("1")
            .to_owned();
        let mut raw = Vec::new();
        response
            .take(MAX_RESPONSE as u64 + 1)
            .read_to_end(&mut raw)?;
        if raw.len() > MAX_RESPONSE {
            return Err("WeType response exceeds size limit".into());
        }
        let plain = match key {
            Some(key) if !raw.is_empty() => decrypt(Cipher::aes_256_ecb(), key, None, &raw)?,
            _ => raw,
        };
        match compression.as_str() {
            "0" | "1" => Ok(plain),
            "2" if snap::raw::decompress_len(&plain)? <= MAX_RESPONSE => {
                Ok(snap::raw::Decoder::new().decompress_vec(&plain)?)
            }
            _ => Err("unsupported WeType response compression or size".into()),
        }
    }
}

fn now() -> CloudResult<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

fn md5(bytes: &[u8]) -> CloudResult<String> {
    Ok(hex::encode_upper(hash(MessageDigest::md5(), bytes)?))
}
