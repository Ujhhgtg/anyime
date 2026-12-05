use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Candidate, FuzzyRule};

const MAX_FRAME: usize = 64 * 1024;

pub const MIN_PAGE_SIZE: u8 = 1;
pub const MAX_PAGE_SIZE: u8 = 10;
pub const DEFAULT_PAGE_SIZE: u8 = 5;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub cloud_input: bool,
    pub page_size: u8,
    pub fuzzy: Vec<FuzzyRule>,
    pub chinese_by_default: bool,
    pub traditional: bool,
    pub full_width: bool,
    pub chinese_punctuation: bool,
    pub toggle_language: Vec<String>,
    pub toggle_traditional: Vec<String>,
    pub toggle_width: Vec<String>,
    pub toggle_punctuation: Vec<String>,
    pub prev_page: Vec<String>,
    pub next_page: Vec<String>,
    pub prev_candidate: Vec<String>,
    pub next_candidate: Vec<String>,
}

impl Config {
    pub fn normalized(mut self) -> Self {
        self.page_size = self.page_size.clamp(MIN_PAGE_SIZE, MAX_PAGE_SIZE);
        self
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cloud_input: false,
            page_size: DEFAULT_PAGE_SIZE,
            fuzzy: Vec::new(),
            chinese_by_default: true,
            traditional: false,
            full_width: false,
            chinese_punctuation: true,
            toggle_language: vec!["Shift_L".into(), "Shift_R".into()],
            toggle_traditional: vec!["Control+Shift+F".into()],
            toggle_width: vec!["Shift+space".into()],
            toggle_punctuation: vec!["Control+period".into()],
            prev_page: vec!["Page_Up".into(), "minus".into()],
            next_page: vec!["Page_Down".into(), "equal".into()],
            prev_candidate: vec!["Up".into(), "Shift+Tab".into()],
            next_candidate: vec!["Down".into(), "Tab".into()],
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Search {
        id: u64,
        input: String,
        traditional: bool,
    },
    Cancel,
    Learn {
        input: String,
        text: String,
        #[serde(default)]
        traditional: bool,
    },
    GetConfig,
    SetConfig {
        config: Config,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Candidates { id: u64, candidates: Vec<Candidate> },
    CloudCandidates { id: u64, candidates: Vec<Candidate> },
    Config { config: Config },
    Error { message: String },
}

pub fn read_frame<T: DeserializeOwned>(mut source: impl Read) -> io::Result<Option<T>> {
    let mut header = [0; 4];
    if source.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    source.read_exact(&mut header[1..])?;
    let size = u32::from_be_bytes(header) as usize;
    if size == 0 || size > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid IPC frame length",
        ));
    }
    let mut bytes = vec![0; size];
    source.read_exact(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

pub fn write_frame(mut sink: impl Write, frame: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(frame)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame exceeds size limit",
        ));
    }
    sink.write_all(&(bytes.len() as u32).to_be_bytes())?;
    sink.write_all(&bytes)
}
