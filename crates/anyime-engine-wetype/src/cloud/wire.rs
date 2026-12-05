use prost::Message;

#[derive(Message)]
pub struct Timestamp {
    #[prost(uint64, tag = "1")]
    pub milliseconds: u64,
}

#[derive(Message)]
pub struct KeyRequest {
    #[prost(string, tag = "1")]
    pub public_key: String,
    #[prost(string, tag = "2")]
    pub previous_server_key: String,
    #[prost(bool, tag = "3")]
    pub need_uin: bool,
    #[prost(string, tag = "4")]
    pub device_code: String,
    #[prost(uint64, tag = "5")]
    pub uin: u64,
    #[prost(string, tag = "8")]
    pub device_info: String,
    #[prost(string, tag = "9")]
    pub device_name: String,
}

#[derive(Message)]
pub struct KeyResponse {
    #[prost(int32, tag = "1")]
    pub status: i32,
    #[prost(string, tag = "2")]
    pub public_key: String,
    #[prost(string, tag = "4")]
    pub registration_token: String,
}

#[derive(Message)]
pub struct UinRequest {
    #[prost(string, tag = "1")]
    pub device_code: String,
    #[prost(string, tag = "2")]
    pub server_key: String,
    #[prost(string, tag = "4")]
    pub uuid: String,
}

#[derive(Message)]
pub struct UinResponse {
    #[prost(int32, tag = "1")]
    pub status: i32,
    #[prost(uint64, tag = "2")]
    pub uin: u64,
}

#[derive(Message)]
pub struct Status {
    #[prost(int32, tag = "1")]
    pub code: i32,
}

#[derive(Message)]
pub struct SearchResponse {
    #[prost(message, optional, tag = "1")]
    pub status: Option<Status>,
    #[prost(message, optional, tag = "5")]
    pub result: Option<SearchResult>,
}

#[derive(Message)]
pub struct SearchResult {
    #[prost(int32, tag = "1")]
    pub status: i32,
    #[prost(message, repeated, tag = "2")]
    pub rows: Vec<SearchRow>,
}

#[derive(Message)]
pub struct SearchRow {
    #[prost(message, optional, tag = "2")]
    pub candidate: Option<SearchCandidate>,
}

#[derive(Message)]
pub struct SearchCandidate {
    #[prost(string, tag = "1")]
    pub text: String,
    #[prost(string, tag = "3")]
    pub syllable: String,
}

// The Android engine encodes the composing input as one field per key.
#[derive(Message)]
pub struct CandidateRequest {
    #[prost(uint32, tag = "1")]
    pub command: u32,
    #[prost(string, tag = "2")]
    pub request_id: String,
    #[prost(message, required, tag = "4")]
    pub body: CandidateRequestBody,
    #[prost(uint64, tag = "5")]
    pub dictionary_version: u64,
}

#[derive(Message)]
pub struct CandidateRequestBody {
    #[prost(message, required, tag = "1")]
    pub metadata: CandidateRequestMetadata,
    #[prost(string, repeated, tag = "3")]
    pub keys: Vec<String>,
    #[prost(uint32, tag = "11")]
    pub limit: u32,
    #[prost(uint32, required, tag = "12")]
    pub mode: u32,
}

#[derive(Message)]
pub struct CandidateRequestMetadata {
    #[prost(uint32, tag = "1")]
    pub platform: u32,
    #[prost(uint32, tag = "2")]
    pub keyboard: u32,
    #[prost(uint32, tag = "3")]
    pub capabilities: u32,
    #[prost(uint32, required, tag = "4")]
    pub input_mode: u32,
    #[prost(uint32, tag = "5")]
    pub protocol_version: u32,
    #[prost(string, tag = "8")]
    pub application: String,
    #[prost(string, tag = "10")]
    pub version: String,
    #[prost(uint32, required, tag = "11")]
    pub field11: u32,
    #[prost(uint32, required, tag = "12")]
    pub field12: u32,
    #[prost(uint32, tag = "13")]
    pub scene: u32,
    #[prost(string, required, tag = "14")]
    pub field14: String,
    #[prost(uint32, tag = "15")]
    pub field15: u32,
}
