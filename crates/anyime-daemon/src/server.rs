use std::{
    fs, io,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::SyncSender,
    },
    time::Instant,
};

use anyime_core::{
    Candidate, ImeEngine, Message, Response, SearchOptions, read_frame, write_frame,
};
use anyime_engine_wetype::WeType;

use crate::{
    cloud_worker::{self, Query},
    state::{State, data_dir, socket_path},
};

pub fn serve() -> io::Result<()> {
    let path = socket_path()?;
    let dir = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("daemon.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(std::fs::TryLockError::Error(error)) => return Err(error),
    }
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let engine = Arc::new(WeType::load(data_dir()?)?);
    let state = Arc::new(Mutex::new(State::load()?));
    let cloud = cloud_worker::start(Arc::clone(&engine), Arc::clone(&state))?;
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    for connection in listener.incoming() {
        let connection = connection?;
        let engine = Arc::clone(&engine);
        let state = Arc::clone(&state);
        let cloud = cloud.clone();
        std::thread::spawn(move || {
            if let Err(error) = client(connection, engine.as_ref(), &state, &cloud) {
                eprintln!("anyime: client: {error}");
            }
        });
    }
    Ok(())
}

fn client(
    mut stream: UnixStream,
    engine: &dyn ImeEngine,
    state: &Mutex<State>,
    cloud: &SyncSender<Query>,
) -> io::Result<()> {
    let output = Arc::new(Mutex::new(stream.try_clone()?));
    let revision = Arc::new(AtomicU64::new(0));
    let result = serve_client(&mut stream, engine, state, cloud, &output, &revision);
    revision.store(0, Ordering::Relaxed);
    result
}

fn serve_client(
    stream: &mut UnixStream,
    engine: &dyn ImeEngine,
    state: &Mutex<State>,
    cloud: &SyncSender<Query>,
    output: &Arc<Mutex<UnixStream>>,
    revision: &Arc<AtomicU64>,
) -> io::Result<()> {
    let mut generation = 0;
    while let Some(message) = read_frame(&mut *stream)? {
        let query = match &message {
            Message::Search {
                id,
                input,
                traditional,
            } => {
                generation += 1;
                revision.store(generation, Ordering::Relaxed);
                (input.len() >= 2 && state.lock().unwrap().config.cloud_input).then(|| Query {
                    id: *id,
                    input: input.clone(),
                    traditional: *traditional,
                    revision: Arc::clone(revision),
                    generation,
                    output: Arc::clone(output),
                    created: Instant::now(),
                })
            }
            Message::Cancel | Message::Learn { .. } => {
                revision.store(0, Ordering::Relaxed);
                None
            }
            _ => None,
        };
        let response = handle(message, engine, state).unwrap_or_else(|error| {
            Some(Response::Error {
                message: error.to_string(),
            })
        });
        if let Some(response) = response {
            write_frame(&*output.lock().unwrap(), &response)?;
        }
        if let Some(query) = query {
            let _ = cloud.try_send(query);
        }
    }
    Ok(())
}

fn handle(
    message: Message,
    engine: &dyn ImeEngine,
    state: &Mutex<State>,
) -> io::Result<Option<Response>> {
    let response = match message {
        Message::Search {
            id,
            input,
            traditional,
        } => {
            let (fuzzy, page_size, learned) = {
                let state = state.lock().unwrap();
                (
                    state.config.fuzzy.clone(),
                    state.config.page_size,
                    state.learned(&input, traditional),
                )
            };
            let options = SearchOptions {
                traditional,
                fuzzy,
                limit: usize::from(page_size).saturating_mul(6).max(30),
            };
            let mut candidates: Vec<_> = learned
                .into_iter()
                .map(|text| Candidate {
                    text,
                    consumed: input.len(),
                })
                .collect();
            for candidate in engine.search(&input, &options) {
                if !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }
            candidates.truncate(options.limit);
            Response::Candidates { id, candidates }
        }
        Message::Learn {
            input,
            text,
            traditional,
        } => {
            state.lock().unwrap().learn(input, text, traditional)?;
            return Ok(None);
        }
        Message::Cancel => return Ok(None),
        Message::GetConfig => Response::Config {
            config: state.lock().unwrap().config.clone(),
        },
        Message::SetConfig { config } => {
            let mut state = state.lock().unwrap();
            state.set_config(config)?;
            Response::Config {
                config: state.config.clone(),
            }
        }
    };
    Ok(Some(response))
}
