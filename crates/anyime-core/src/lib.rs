use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Candidate {
    pub text: String,
    pub consumed: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct SearchOptions {
    pub fuzzy: Vec<FuzzyRule>,
    pub traditional: bool,
    pub limit: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            fuzzy: Vec::new(),
            traditional: false,
            limit: 30,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FuzzyRule {
    ZZh,
    CCh,
    SSh,
    NL,
    RL,
    HF,
    GK,
    AnAng,
    EnEng,
    InIng,
    IanIang,
    UanUang,
    OnOng,
    HuiFei,
    HuangWang,
    UnOng,
    UnIong,
    AnAi,
    EngOng,
}

pub trait ImeEngine: Send + Sync {
    fn search(&self, input: &str, options: &SearchOptions) -> Vec<Candidate>;
}

mod protocol;
pub use protocol::{Config, Message, Response, read_frame, write_frame};
