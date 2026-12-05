use std::{
    io,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

use anyime_core::{Candidate, Response, write_frame};
use anyime_engine_wetype::{WeType, cloud::CloudClient};

use crate::state::{State, xdg};

pub struct Query {
    pub id: u64,
    pub input: String,
    pub traditional: bool,
    pub revision: Arc<AtomicU64>,
    pub generation: u64,
    pub output: Arc<Mutex<UnixStream>>,
    pub created: Instant,
}

impl Query {
    fn is_current(&self) -> bool {
        self.revision.load(Ordering::Relaxed) == self.generation
    }
}

pub fn start(engine: Arc<WeType>, state: Arc<Mutex<State>>) -> io::Result<SyncSender<Query>> {
    let path = xdg("XDG_STATE_HOME", ".local/state")?.join("anyime/wetype-registration.json");
    let (send, receive) = sync_channel(64);
    std::thread::spawn(move || run(receive, engine, state, path));
    Ok(send)
}

fn run(queries: Receiver<Query>, engine: Arc<WeType>, state: Arc<Mutex<State>>, path: PathBuf) {
    let mut client = None;
    let mut retry_after = Instant::now();
    let debounce = Duration::from_millis(145);
    'outer: while let Ok(mut query) = queries.recv() {
        // Coalesce bursts of keystrokes before sending the active composition.
        loop {
            while let Ok(newer) = queries.try_recv() {
                query = newer;
            }
            if !query.is_current() {
                continue 'outer;
            }
            let remaining = debounce.saturating_sub(query.created.elapsed());
            if remaining.is_zero() {
                break;
            }
            match queries.recv_timeout(remaining) {
                Ok(newer) => query = newer,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if !query.is_current()
            || !state.lock().unwrap().config.cloud_input
            || Instant::now() < retry_after
        {
            continue;
        }
        let result = (|| {
            if client.is_none() {
                client = Some(CloudClient::new(path.clone())?);
            }
            client.as_mut().unwrap().search(&query.input)
        })();
        match result {
            Ok(rows) if query.is_current() && state.lock().unwrap().config.cloud_input => {
                let candidates: Vec<_> = rows
                    .into_iter()
                    .filter_map(|(text, syllables)| {
                        let consumed = candidate_length(&query.input, &syllables)?;
                        let text = if query.traditional {
                            engine.to_traditional(&text)
                        } else {
                            text
                        };
                        Some(Candidate { text, consumed })
                    })
                    .collect();
                if !candidates.is_empty() {
                    let _ = write_frame(
                        &*query.output.lock().unwrap(),
                        &Response::CloudCandidates {
                            id: query.id,
                            candidates,
                        },
                    );
                }
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("anyime: WeType cloud query: {error}");
                retry_after = Instant::now() + Duration::from_secs(5);
            }
        }
    }
}

fn candidate_length(input: &str, syllables: &str) -> Option<usize> {
    if input.is_empty() {
        return None;
    }
    if let Some(consumed) = exact_prefix_length(input, syllables) {
        return Some(consumed);
    }
    // WeType cloud search also returns abbreviated, fuzzy, and typo-corrected
    // candidates for the full composing input.
    Some(input.len())
}

fn exact_prefix_length(input: &str, syllables: &str) -> Option<usize> {
    let mut typed = input.bytes().enumerate().filter(|&(_, key)| key != b'\'');
    let mut consumed = 0;
    for key in syllables.bytes().filter(|&key| key != b',' && key != b'\'') {
        let (index, actual) = typed.next()?;
        if actual != key {
            return None;
        }
        consumed = index + 1;
    }
    if consumed == 0 {
        return None;
    }
    Some(consumed + usize::from(input.as_bytes().get(consumed) == Some(&b'\'')))
}

#[cfg(test)]
mod tests {
    use super::candidate_length;

    #[test]
    fn candidate_length_supports_full_prefix_abbreviated_and_corrected_cloud_results() {
        assert_eq!(candidate_length("daofantiangang", "dao,fan,tian,gang"), Some(14));
        assert_eq!(candidate_length("daofantiangangx", "dao,fan,tian,gang"), Some(14));
        assert_eq!(candidate_length("xi'an", "xi,an"), Some(5));
        assert_eq!(candidate_length("dftg", "dao,fan,tian,gang"), Some(4));
        assert_eq!(candidate_length("wsm", "wei,shen,me"), Some(3));
        assert_eq!(candidate_length("nh", "ni,hao"), Some(2));
        assert_eq!(candidate_length("zhguo", "zhong,guo"), Some(5));
        assert_eq!(candidate_length("zongguo", "zhong,guo"), Some(7));
        assert_eq!(candidate_length("nihaoz", "ni,hao,a"), Some(6));
        assert_eq!(candidate_length("", "ni,hao"), None);
    }
}
