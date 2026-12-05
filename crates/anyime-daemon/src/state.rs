use std::{borrow::Cow, collections::BTreeMap, env, fs, io, path::PathBuf};

use anyime_core::Config;

pub fn xdg(variable: &str, fallback: &str) -> io::Result<PathBuf> {
    if let Some(dir) = env::var_os(variable).filter(|path| PathBuf::from(path).is_absolute()) {
        return Ok(dir.into());
    }
    let home = env::var_os("HOME")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is unset"))?;
    Ok(PathBuf::from(home).join(fallback))
}

pub fn socket_path() -> io::Result<PathBuf> {
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is unset"))?;
    Ok(runtime.join("anyime/daemon.sock"))
}

pub fn data_dir() -> io::Result<PathBuf> {
    if let Some(override_dir) = env::var_os("ANYIME_WETYPE_DATA_DIR") {
        return Ok(override_dir.into());
    }
    let user = xdg("XDG_DATA_HOME", ".local/share")?.join("anyime/engines/wetype");
    if user.join("bwcn.bin").is_file() {
        return Ok(user);
    }
    for dir in env::split_paths(
        &env::var_os("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into()),
    ) {
        let system = dir.join("anyime/engines/wetype");
        if system.join("bwcn.bin").is_file() {
            return Ok(system);
        }
    }
    Ok(user)
}

pub struct State {
    config_path: PathBuf,
    history_path: PathBuf,
    pub config: Config,
    history: BTreeMap<String, BTreeMap<String, u64>>,
}

impl State {
    pub fn load() -> io::Result<Self> {
        let config_path = xdg("XDG_CONFIG_HOME", ".config")?.join("anyime/config.toml");
        let history_path = xdg("XDG_STATE_HOME", ".local/state")?.join("anyime/history.json");
        let config: Config = match fs::read_to_string(&config_path) {
            Ok(raw) => {
                toml::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Config::default(),
            Err(error) => return Err(error),
        };
        let config = config.normalized();
        let history = match fs::read(&history_path) {
            Ok(raw) => serde_json::from_slice(&raw)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            config_path,
            history_path,
            config,
            history,
        })
    }

    fn replace(path: &PathBuf, data: &[u8]) -> io::Result<()> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        fs::create_dir_all(path.parent().unwrap())?;
        let pending = path.with_extension("tmp");
        let mut file = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&pending)?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(pending, path)
    }

    pub fn set_config(&mut self, config: Config) -> io::Result<()> {
        let config = config.normalized();
        let encoded = toml::to_string_pretty(&config).map_err(io::Error::other)?;
        Self::replace(&self.config_path, encoded.as_bytes())?;
        self.config = config;
        Ok(())
    }

    pub fn learn(&mut self, input: String, text: String, traditional: bool) -> io::Result<()> {
        if input.is_empty()
            || input.len() > 64
            || text.is_empty()
            || text.len() > 256
            || !input.bytes().all(|b| b.is_ascii_lowercase() || b == b'\'')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid learned entry",
            ));
        }
        let count = self
            .history
            .entry(history_key(&input, traditional).into_owned())
            .or_default()
            .entry(text)
            .or_default();
        *count = count.saturating_add(1);
        Self::replace(&self.history_path, &serde_json::to_vec(&self.history)?)
    }

    pub fn learned(&self, input: &str, traditional: bool) -> Vec<String> {
        let key = history_key(input, traditional);
        let mut rows: Vec<_> = self
            .history
            .get(key.as_ref())
            .into_iter()
            .flatten()
            .collect();
        rows.sort_by(|a, b| b.1.cmp(a.1));
        rows.into_iter()
            .take(5)
            .map(|(text, _)| text.clone())
            .collect()
    }
}

fn history_key(input: &str, traditional: bool) -> Cow<'_, str> {
    if traditional {
        Cow::Owned(format!("traditional:{input}"))
    } else {
        Cow::Borrowed(input)
    }
}
